// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue
import mason.v1.CommandResult
import mason.v1.OwnerMessage
import mason.v1.ServerMessage
import mason.v1.SessionUpdate

/** s1661 in Compose (task 1625): the owner chat's logic, mirroring the Swift ChatTests, without a window. */
class ChatTest {
    private val everyKind = """
    {"session":{"id":7,"task":12,"kind":"task","state":"working","working":true,"account":"work","provider":"claude",
     "model":"sonnet","effort":"","access":"write","partial":"Looking at the par",
     "caps":{"text_deltas":true,"resume":true,"plan_reports":true,"read_only":true,"model_on_resume":true},
     "messages":[
      {"id":1,"role":"owner","kind":"owner","text":"fix it","meta":{}},
      {"id":2,"role":"tool","kind":"status","text":"x","meta":{"account":"work","provider":"claude","model":"claude-sonnet-x","tokens":{"input":10,"output":5,"cost_usd":0.5},"context":{"used":42000,"window":200000}}},
      {"id":3,"role":"tool","kind":"tool","text":"Bash cargo test","meta":{"name":"Bash","input":"cargo test\n--all"}},
      {"id":4,"role":"tool","kind":"edit","text":"edit a.rs","meta":{"path":"a.rs","tool":"Edit","old":"a\nb\nc","new":"a\nB\nc","truncated":false}},
      {"id":5,"role":"tool","kind":"plan","text":"plan","meta":{"items":[{"text":"one","status":"done"}]}},
      {"id":6,"role":"tool","kind":"plan","text":"plan","meta":{"items":[{"text":"one","status":"done"},{"text":"two","status":"doing"}]}},
      {"id":7,"role":"tool","kind":"notice","text":"stopped by the owner","meta":{"what":"stopped"}},
      {"id":8,"role":"agent","kind":"agent","text":"Done.","meta":{}},
      {"id":9,"role":"agent","text":"old row without a kind"}
     ]}}
    """

    private fun transcript(state: String, working: Boolean, extra: String = "") =
        OwnerSessionTranscript.parse("""{"session":{"id":1,"state":"$state","working":$working$extra,"messages":[]}}""")

    @Test
    fun everyMessageKindAndItsMetaAreParsed() {
        val t = OwnerSessionTranscript.parse(everyKind)
        assertEquals(7L, t.id)
        assertEquals(12L, t.task)
        assertEquals(listOf("claude", "sonnet", "write", "Looking at the par"), listOf(t.provider, t.model, t.access, t.partial))
        assertTrue(t.caps.textDeltas)
        assertEquals(listOf("owner", "status", "tool", "edit", "plan", "plan", "notice", "agent", "agent"), t.messages.map { it.kind })
        assertEquals(ChatTool("Bash", "cargo test\n--all"), t.messages[2].tool)
        assertEquals("a\nb\nc", t.messages[3].edit?.old)
        assertEquals("a.rs", t.messages[3].edit?.path)
        assertEquals(listOf("done", "doing"), t.messages[5].plan.map { it.status })
        assertEquals("stopped", t.messages[6].what)
        assertEquals("claude-sonnet-x", t.latestStatus?.model)
        assertEquals(0.21, t.latestStatus?.contextFill ?: 0.0, 0.0001)
        assertEquals(0.5, t.latestStatus?.costUSD)
    }

    @Test
    fun rowsDropStatusAndStalePlansAndFoldAnEditIntoItsToolRow() {
        val messages = OwnerSessionTranscript.parse(everyKind).messages
        val rows = ChatRows.rows(messages)
        assertEquals(listOf(1L, 3L, 6L, 7L, 8L, 9L), rows.map { it.id })
        val tool = rows[1] as ChatRows.Row.Tool
        assertEquals(4L, tool.edit?.id)
        assertEquals("Bash · cargo test", ChatRows.toolLine(messages[2]))
        // An edit with no tool row before it stands alone.
        val alone = ChatRows.rows(listOf(ChatMessage(id = 1, role = "tool", kind = "edit", text = "e")))
        assertEquals(1, alone.size)
        assertTrue(alone[0] is ChatRows.Row.Edit)
    }

    @Test
    fun aPushedUpdateAddsRowsReplacesChangedOnesAndReportsAGap() {
        var t = OwnerSessionTranscript.parse(everyKind)
        val more = OwnerMessage(id = 10, role = "agent", kind = "agent", text = "more")
        val plan = OwnerMessage(id = 6, role = "tool", kind = "plan", meta = """{"items":[{"text":"one","status":"done"},{"text":"two","status":"done"}]}""")
        val u = SessionUpdate(session = 7, after = 9, messages = listOf(plan, more), working = false, partial = "")
        val a = t.apply(u)
        assertTrue(a.contiguous)
        t = a.transcript
        assertEquals(10, t.messages.size)
        assertEquals(listOf("done", "done"), t.messages.first { it.id == 6L }.plan.map { it.status })
        assertFalse(t.working)
        assertEquals("open", t.state)
        assertEquals("", t.partial)
        // Rows 11 and 12 were missed.
        assertFalse(t.apply(u.copy(after = 12, messages = listOf(more.copy(id = 13)))).contiguous)
        // Another session's update changes nothing.
        assertFalse(t.apply(u.copy(session = 8, working = true)).transcript.working)
    }

    @Test
    fun theMarkdownSplitterFindsHeadingsListsParagraphsAndFencedCode() {
        val text = "# Title\nSome *text*\nmore\n\n- one\n- two\n  wrapped\n1. first\n\n```swift\nlet x = 1\n\nlet y = 2\n```\nAfter"
        assertEquals(
            listOf(
                ChatBlock.Heading(1, "Title"),
                ChatBlock.Paragraph("Some *text*\nmore"),
                ChatBlock.ListBlock(false, listOf("one", "two wrapped")),
                ChatBlock.ListBlock(true, listOf("first")),
                ChatBlock.Code("swift", "let x = 1\n\nlet y = 2"),
                ChatBlock.Paragraph("After"),
            ),
            ChatMarkdown.blocks(text),
        )
        // An unclosed fence is code to the end (the agent is still writing).
        assertEquals(listOf<ChatBlock>(ChatBlock.Code("", "abc")), ChatMarkdown.blocks("```\nabc"))
        assertEquals(listOf<ChatBlock>(ChatBlock.Paragraph("#hashtag")), ChatMarkdown.blocks("#hashtag"))
    }

    @Test
    fun theDiffIsCompact() {
        val d = ChatDiff.lines("a\nb\nc", "a\nB\nc")
        assertEquals(
            listOf(DiffLine(DiffLine.Kind.CONTEXT, "a"), DiffLine(DiffLine.Kind.REMOVED, "b"), DiffLine(DiffLine.Kind.ADDED, "B"), DiffLine(DiffLine.Kind.CONTEXT, "c")),
            d.lines,
        )
        assertEquals(listOf(DiffLine.Kind.ADDED, DiffLine.Kind.ADDED), ChatDiff.lines(null, "x\ny").lines.map { it.kind })
        val long = ChatDiff.lines(null, (0 until 30).joinToString("\n"), limit = 10)
        assertEquals(10, long.lines.size)
        assertEquals(20, long.more)
    }

    @Test
    fun pastedTerminalOutputIsFencedAndCanBeUndone() {
        val out = "$ cargo test\nerror[E0308]: mismatched types\n  --> src/a.rs:4:5\n"
        var c = ChatComposer().draftChanged("", out)
        assertEquals("```\n$ cargo test\nerror[E0308]: mismatched types\n  --> src/a.rs:4:5\n```\n", c.draft)
        assertTrue(c.canUndoFence)
        c = c.undoFence()
        assertEquals(out, c.draft)
        assertFalse(c.canUndoFence)
        // Typed text is never fenced, nor is a pasted paragraph of prose, nor one line.
        val d = ChatComposer().draftChanged("", "a").draftChanged("a", "a\n")
        assertEquals("a\n", d.draft)
        assertFalse(ChatComposer().draftChanged("", "Please look at the parser.\nThen tell me what you think about it.").canUndoFence)
        assertFalse(ChatComposer().draftChanged("", "$ ls").canUndoFence)
        // A paste in the middle keeps the text around it.
        val m = ChatComposer().draftChanged("", "see: end").draftChanged("see: end", "see: $ ls\nfoo\nbar\n end")
        assertTrue(m.draft.startsWith("see: \n```\n$ ls\nfoo\nbar\n```\n") && m.draft.endsWith("end"), m.draft)
        assertFalse(ChatPaste.looksLikeTerminalOutput("```\n$ a\n$ b\n```"))
    }

    @Test
    fun aMessageTypedWhileTheAgentRepliesIsQueuedAndSentWhenTheTurnEnds() {
        var c = ChatComposer(draft = "  one  ")
        var step = c.submit(working = false)
        assertEquals("one", step.send)
        assertEquals("", step.composer.draft)
        c = step.composer.copy(draft = "two")
        step = c.submit(working = true)
        assertNull(step.send)
        c = step.composer.copy(draft = "three")
        c = c.submit(working = true).composer
        assertEquals(listOf("two", "three"), c.queued.map { it.text })
        c = c.removeQueued(c.queued[0].id)
        step = c.turnEnded()
        assertEquals("three", step.send)
        assertNull(step.composer.turnEnded().send)
        val blank = ChatComposer(draft = "   ")
        assertNull(blank.submit(working = false).send)
        assertFalse(blank.canSend)
    }

    @Test
    fun upInAnEmptyComposerRecallsTheLastMessageAndASeedIsNeverOverTypedText() {
        assertNull(ChatComposer().historyUp(emptyList()))
        var c = ChatComposer(draft = "hello").submit(working = false).composer
        assertEquals(1, c.submitted)
        // The sent message comes back from the transcript.
        val sent = listOf(ChatMessage(1, "owner", text = "hello"))
        c = assertNotNull(c.historyUp(sent))
        assertEquals("hello", c.draft)
        // An edited draft is the cursor's.
        assertNull(c.copy(draft = "hello!").historyUp(sent))
        assertEquals("hello", c.seed("drafted").draft)
        assertEquals("drafted", c.copy(draft = "").seed("drafted").draft)
    }

    @Test
    fun theModelSendsQueuesAndFlushesOnTheTurnEnd() {
        val model = MonitorModel()
        val sent = mutableListOf<String>()
        model.sender = { c -> c.raw?.takeIf { it.path.endsWith("/messages") }?.let { sent += it.json } }
        model.ownerSessionDialog = 7
        model.ownerSession = OwnerSessionTranscript.parse("""{"session":{"id":7,"state":"open","working":false,"messages":[]}}""")
        model.chatComposer = ChatComposer(draft = "first")
        model.submitChat()
        assertEquals(1, sent.size)
        assertTrue(model.ownerSession?.working == true)
        model.chatComposer = model.chatComposer.copy(draft = "second")
        model.submitChat()
        assertEquals(1, sent.size)
        assertEquals(1, model.chatComposer.queued.size)
        model.apply(ServerMessage(session_update = SessionUpdate(session = 7, working = false)))
        assertEquals(2, sent.size)
        assertTrue(sent[1].contains("second"))
        assertTrue(model.chatComposer.queued.isEmpty())
    }

    @Test
    fun stopAndEscAreOfferedOnlyWhileAnOpenSessionWorks() {
        assertTrue(ChatControls.canStop(transcript("working", true)))
        assertTrue(ChatControls.escapeStops(transcript("working", true)))
        assertFalse(ChatControls.canStop(transcript("open", false)))
        assertFalse(ChatControls.escapeStops(transcript("open", false)))
        assertFalse(ChatControls.canStop(transcript("ended", true)))
        assertTrue(ChatControls.canChangeSettings(transcript("open", false)))
        assertFalse(ChatControls.canChangeSettings(transcript("working", true)))
        assertFalse(ChatControls.canWrite(transcript("ended", false)))
        assertTrue(ChatControls.canEnd(transcript("working", true)))
        assertFalse(ChatControls.canStop(OwnerSessionTranscript()))
    }

    @Test
    fun theWorkingIndicatorFollowsTheAdapterCapability() {
        var t = transcript("working", true, ""","partial":"abc","caps":{"text_deltas":true}""")
        assertTrue(ChatControls.showsPartial(t))
        assertFalse(ChatControls.showsWorking(t))
        t = t.copy(partial = "")
        assertTrue(ChatControls.showsWorking(t))
        t = t.copy(caps = t.caps.copy(textDeltas = false), partial = "x")
        assertTrue(ChatControls.showsWorking(t))
        t = t.copy(working = false)
        assertFalse(ChatControls.showsWorking(t))
        assertFalse(ChatControls.showsPartial(t))
    }

    @Test
    fun theHeaderLineNamesTaskProviderModelAccessAndContext() {
        val t = OwnerSessionTranscript.parse(everyKind)
        assertEquals("#12 Fix it · claude · claude-sonnet-x · can edit · 21% context", ChatHeader.line(t, "Fix it"))
        var plain = OwnerSessionTranscript.parse("""{"session":{"id":1,"task":3,"kind":"task","provider":"codex","model":"gpt","access":"","messages":[]}}""")
        assertEquals("#3 · codex · gpt · read-only", ChatHeader.line(plain))
        plain = OwnerSessionTranscript.parse("""{"session":{"id":1,"kind":"health","messages":[]}}""")
        assertEquals("Pipeline health · read-only", ChatHeader.line(plain))
    }

    private val choices = """
    {"accounts":[{"account":"work","provider":"claude","billing":"flat","default_model":"opus","models":["opus","sonnet"],"effort_levels":["low","high"],"read_only":true},
                 {"account":"oc","provider":"opencode","billing":"free","default_model":null,"models":[],"effort_levels":[],"read_only":false}],
     "access":["read_only","write"],"default_access":"read_only"}
    """

    @Test
    fun thePickerIsBuiltFromTheChoices() {
        val c = ChatChoices.parse(choices)
        assertEquals(listOf("work (claude)", "oc (opencode)"), c.accounts.map { it.label })
        assertEquals(listOf("", "opus", "sonnet"), c.models("work"))
        assertEquals(listOf("", "low", "high"), c.effortLevels("work"))
        assertEquals(listOf(""), c.models("oc"))
        assertEquals(listOf(true, true), c.accessOptions("work").map { it.enabled })
        // OpenCode has no read-only mode: that choice is off.
        assertEquals(listOf(false, true), c.accessOptions("oc").map { it.enabled })
        assertEquals("default (opus)", ChatChoices.modelLabel("", "opus"))
        assertEquals("""{"account":"oc"}""", ChatChoices.settingsBody(account = "oc"))
        assertEquals("""{"access":"write","model":""}""", ChatChoices.settingsBody(model = "", access = "write"))
    }

    @Test
    fun theHistoryListsEndedSessionsNewestFirst() {
        val json = """{"sessions":[{"id":1,"task":4,"kind":"task","state":"ended","provider":"claude","model":"sonnet","ended_ms":5,"last_activity_ms":5},{"id":2,"task":null,"kind":"health","state":"open","last_activity_ms":9},{"id":3,"task":6,"kind":"task","state":"ended","provider":"codex","model":"","ended_ms":8,"last_activity_ms":8}]}"""
        val e = SessionHistoryEntry.ended(json)
        assertEquals(listOf(3L, 1L), e.map { it.id })
        assertEquals(listOf("#6 · codex", "#4 · claude sonnet"), e.map { it.label })
    }

    @Test
    fun theTaskChatSeedsTheComposerWithoutSending() {
        val model = MonitorModel()
        val sent = mutableListOf<String>()
        model.sender = { c -> c.raw?.let { sent += it.path } }
        model.apply(ServerMessage(result = CommandResult(id = "osession-open:12", ok = true, json = """{"session":{"id":7,"task":12,"created":true,"draft":"Task #12 failed. Look at it."}}""")))
        assertEquals(7L, model.ownerSessionDialog)
        assertEquals("Task #12 failed. Look at it.", model.chatComposer.draft)
        assertFalse(sent.any { it.endsWith("/messages") })
        // A step running asks for a confirm instead.
        model.apply(ServerMessage(result = CommandResult(id = "osession-open:13", ok = false, error = "the task's step is running", json = """{"step_running":true}""")))
        assertEquals(13L, model.chatStepRunning)
    }
}
