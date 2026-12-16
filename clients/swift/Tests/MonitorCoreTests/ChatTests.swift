// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest

@testable import MonitorCore

/// s1661: the owner chat's logic, without a window.
@MainActor
final class ChatTests: XCTestCase {
    static let everyKind = """
    {"session":{"id":7,"task":12,"kind":"task","state":"working","working":true,"account":"work","provider":"claude",
     "model":"sonnet","effort":"","access":"write","partial":"Looking at the par",
     "caps":{"text_deltas":true,"resume":true,"plan_reports":true,"read_only":true,"model_on_resume":true},
     "messages":[
      {"id":1,"role":"owner","kind":"owner","text":"fix it","meta":{}},
      {"id":2,"role":"tool","kind":"status","text":"x","meta":{"account":"work","provider":"claude","model":"claude-sonnet-x","tokens":{"input":10,"output":5,"cost_usd":0.5},"context":{"used":42000,"window":200000}}},
      {"id":3,"role":"tool","kind":"tool","text":"Bash cargo test","meta":{"name":"Bash","input":"cargo test\\n--all"}},
      {"id":4,"role":"tool","kind":"edit","text":"edit a.rs","meta":{"path":"a.rs","tool":"Edit","old":"a\\nb\\nc","new":"a\\nB\\nc","truncated":false}},
      {"id":5,"role":"tool","kind":"plan","text":"plan","meta":{"items":[{"text":"one","status":"done"}]}},
      {"id":6,"role":"tool","kind":"plan","text":"plan","meta":{"items":[{"text":"one","status":"done"},{"text":"two","status":"doing"}]}},
      {"id":7,"role":"tool","kind":"notice","text":"stopped by the owner","meta":{"what":"stopped"}},
      {"id":8,"role":"agent","kind":"agent","text":"Done.","meta":{}},
      {"id":9,"role":"agent","text":"old row without a kind"}
     ]}}
    """

    func testEveryMessageKindAndItsMetaAreParsed() {
        let t = OwnerSessionTranscript(json: Self.everyKind)
        XCTAssertEqual(t.id, 7)
        XCTAssertEqual(t.task, 12)
        XCTAssertEqual([t.provider, t.model, t.access, t.partial], ["claude", "sonnet", "write", "Looking at the par"])
        XCTAssertTrue(t.caps.textDeltas)
        XCTAssertEqual(t.messages.map(\.kind), ["owner", "status", "tool", "edit", "plan", "plan", "notice", "agent", "agent"])
        XCTAssertEqual(t.messages[2].tool, ChatTool(name: "Bash", input: "cargo test\n--all"))
        XCTAssertEqual(t.messages[3].edit?.old, "a\nb\nc")
        XCTAssertEqual(t.messages[3].edit?.path, "a.rs")
        XCTAssertEqual(t.messages[5].plan.map(\.status), ["done", "doing"])
        XCTAssertEqual(t.messages[6].what, "stopped")
        XCTAssertEqual(t.latestStatus?.model, "claude-sonnet-x")
        XCTAssertEqual(t.latestStatus?.contextFill ?? 0, 0.21, accuracy: 0.0001)
        XCTAssertEqual(t.latestStatus?.costUSD, 0.5)
    }

    func testChoicesUseTheFirstLaterOwnerEvenWithMultipleReplies() {
        let a = ChatMessage(id: 1, role: "agent", kind: "choices", text: "A?")
        let b = ChatMessage(id: 2, role: "agent", kind: "choices", text: "B?")
        let first = ChatMessage(id: 3, role: "owner", text: "yes")
        let second = ChatMessage(id: 4, role: "owner", text: "no")
        let c = ChatMessage(id: 5, role: "agent", kind: "choices", text: "C?")
        XCTAssertEqual(ChatRows.rows([a, first]), [.choices(a, answered: first), .owner(first)])
        XCTAssertEqual(ChatRows.rows([a, b, first, second, c]), [
            .choices(a, answered: first), .choices(b, answered: first),
            .owner(first), .owner(second), .choices(c, answered: nil),
        ])
    }

    func testRowsDropStatusAndStalePlansAndFoldAnEditIntoItsToolRow() {
        let rows = ChatRows.rows(OwnerSessionTranscript(json: Self.everyKind).messages)
        XCTAssertEqual(rows.map(\.id), [1, 3, 6, 7, 8, 9])
        guard case .tool(_, let edit?) = rows[1] else { return XCTFail("the edit is not folded") }
        XCTAssertEqual(edit.id, 4)
        XCTAssertEqual(ChatRows.toolLine(OwnerSessionTranscript(json: Self.everyKind).messages[2]), "Bash · cargo test")
        // An edit with no tool row before it stands alone.
        let alone = ChatRows.rows([ChatMessage(id: 1, role: "tool", kind: "edit", text: "e")])
        XCTAssertEqual(alone.count, 1)
        if case .edit = alone[0] {} else { XCTFail("not a lone edit") }
    }

    func testAPushedUpdateAddsRowsReplacesChangedOnesAndReportsAGap() {
        var t = OwnerSessionTranscript(json: Self.everyKind)
        var u = Mason_V1_SessionUpdate()
        u.session = 7
        u.after = 9
        var m = Mason_V1_OwnerMessage()
        m.id = 10; m.role = "agent"; m.kind = "agent"; m.text = "more"
        var plan = Mason_V1_OwnerMessage()
        plan.id = 6; plan.role = "tool"; plan.kind = "plan"; plan.meta = #"{"items":[{"text":"one","status":"done"},{"text":"two","status":"done"}]}"#
        u.messages = [plan, m]
        u.working = false
        u.partial = ""
        XCTAssertTrue(t.apply(update: u))
        XCTAssertEqual(t.messages.count, 10)
        XCTAssertEqual(t.messages.first { $0.id == 6 }?.plan.map(\.status), ["done", "done"])
        XCTAssertFalse(t.working)
        XCTAssertEqual(t.state, "open")
        XCTAssertEqual(t.partial, "")
        // Rows 11 and 12 were missed.
        u.after = 12
        m.id = 13
        u.messages = [m]
        XCTAssertFalse(t.apply(update: u))
        // Another session's update changes nothing.
        u.session = 8
        u.working = true
        _ = t.apply(update: u)
        XCTAssertFalse(t.working)
    }

    func testTheMarkdownSplitterFindsHeadingsListsParagraphsAndFencedCode() {
        let text = "# Title\nSome *text*\nmore\n\n- one\n- two\n  wrapped\n1. first\n\n```swift\nlet x = 1\n\nlet y = 2\n```\nAfter"
        XCTAssertEqual(ChatMarkdown.blocks(text), [
            .heading(level: 1, text: "Title"),
            .paragraph("Some *text*\nmore"),
            .list(ordered: false, items: ["one", "two wrapped"]),
            .list(ordered: true, items: ["first"]),
            .code(language: "swift", text: "let x = 1\n\nlet y = 2"),
            .paragraph("After"),
        ])
        // An unclosed fence is code to the end (the agent is still writing).
        XCTAssertEqual(ChatMarkdown.blocks("```\nabc"), [.code(language: "", text: "abc")])
        XCTAssertEqual(ChatMarkdown.blocks("#hashtag"), [.paragraph("#hashtag")])
    }

    func testTheDiffIsCompact() {
        let d = ChatDiff.lines(old: "a\nb\nc", new: "a\nB\nc")
        XCTAssertEqual(d.lines, [DiffLine(kind: .context, text: "a"), DiffLine(kind: .removed, text: "b"), DiffLine(kind: .added, text: "B"), DiffLine(kind: .context, text: "c")])
        XCTAssertEqual(ChatDiff.lines(old: nil, new: "x\ny").lines.map(\.kind), [.added, .added])
        let long = ChatDiff.lines(old: nil, new: (0..<30).map(String.init).joined(separator: "\n"), limit: 10)
        XCTAssertEqual(long.lines.count, 10)
        XCTAssertEqual(long.more, 20)
    }

    // MARK: composer

    func testPastedTerminalOutputIsFencedAndCanBeUndone() {
        var c = ChatComposer()
        let out = "$ cargo test\nerror[E0308]: mismatched types\n  --> src/a.rs:4:5\n"
        c.draftChanged(old: "", new: out)
        XCTAssertEqual(c.draft, "```\n$ cargo test\nerror[E0308]: mismatched types\n  --> src/a.rs:4:5\n```\n")
        XCTAssertTrue(c.canUndoFence)
        c.undoFence()
        XCTAssertEqual(c.draft, out)
        XCTAssertFalse(c.canUndoFence)
        // Typed text is never fenced, nor is a pasted paragraph of prose, nor one line.
        var d = ChatComposer()
        d.draftChanged(old: "", new: "a")
        d.draftChanged(old: "a", new: "a\n")
        XCTAssertEqual(d.draft, "a\n")
        var p = ChatComposer()
        p.draftChanged(old: "", new: "Please look at the parser.\nThen tell me what you think about it.")
        XCTAssertFalse(p.canUndoFence)
        var one = ChatComposer()
        one.draftChanged(old: "", new: "$ ls")
        XCTAssertFalse(one.canUndoFence)
        // A paste in the middle keeps the text around it.
        var m = ChatComposer()
        m.draftChanged(old: "", new: "see: end")
        m.draftChanged(old: "see: end", new: "see: $ ls\nfoo\nbar\n end")
        XCTAssertTrue(m.draft.hasPrefix("see: \n```\n$ ls\nfoo\nbar\n```\n") && m.draft.hasSuffix("end"), m.draft)
        XCTAssertFalse(ChatPaste.looksLikeTerminalOutput("```\n$ a\n$ b\n```"))
    }

    func testAMessageTypedWhileTheAgentRepliesIsQueuedAndSentWhenTheTurnEnds() {
        var c = ChatComposer()
        c.draft = "  one  "
        XCTAssertEqual(c.submit(working: false), "one")
        XCTAssertEqual(c.draft, "")
        c.draft = "two"
        XCTAssertNil(c.submit(working: true))
        c.draft = "three"
        XCTAssertNil(c.submit(working: true))
        XCTAssertEqual(c.queued.map(\.text), ["two", "three"])
        c.removeQueued(c.queued[0].id)
        XCTAssertEqual(c.turnEnded(), "three")
        XCTAssertNil(c.turnEnded())
        c.draft = "   "
        XCTAssertNil(c.submit(working: false))
        XCTAssertFalse(c.canSend)
    }

    func testASeedIsNeverOverTypedText() {
        var c = ChatComposer()
        c.draft = "hello"
        c.seed("drafted")
        XCTAssertEqual(c.draft, "hello")
        c.draft = ""
        c.seed("drafted")
        XCTAssertEqual(c.draft, "drafted")
    }

    // MARK: composer history (s2294)

    private func owners(_ texts: [String]) -> [ChatMessage] {
        var out: [ChatMessage] = []
        for (i, t) in texts.enumerated() {
            out.append(ChatMessage(id: UInt64(2 * i + 1), role: "owner", text: t))
            out.append(ChatMessage(id: UInt64(2 * i + 2), role: "agent", text: "reply \(i)"))
        }
        return out
    }

    func testHistoryUpWalksBackNewestFirstAndDownReturnsToAnEmptyDraft() {
        let msgs = owners(["one", "two", "three"])
        var c = ChatComposer()
        XCTAssertTrue(c.historyUp(msgs)); XCTAssertEqual(c.draft, "three")
        XCTAssertTrue(c.historyUp(msgs)); XCTAssertEqual(c.draft, "two")
        XCTAssertTrue(c.historyUp(msgs)); XCTAssertEqual(c.draft, "one")
        // At the oldest, Up stays there.
        XCTAssertTrue(c.historyUp(msgs)); XCTAssertEqual(c.draft, "one")
        XCTAssertTrue(c.historyDown(msgs)); XCTAssertEqual(c.draft, "two")
        XCTAssertTrue(c.historyDown(msgs)); XCTAssertEqual(c.draft, "three")
        XCTAssertTrue(c.historyDown(msgs)); XCTAssertEqual(c.draft, "")
        // Past the newest, Down is the cursor's again.
        XCTAssertFalse(c.historyDown(msgs))
    }

    func testAnEditedRecalledDraftIgnoresUpAndDown() {
        let msgs = owners(["one", "two"])
        var c = ChatComposer()
        XCTAssertTrue(c.historyUp(msgs))
        c.draftChanged(old: c.draft, new: c.draft + " more")
        XCTAssertFalse(c.historyUp(msgs))
        XCTAssertFalse(c.historyDown(msgs))
        XCTAssertEqual(c.draft, "two more")
        // Typed text is never replaced either.
        var d = ChatComposer()
        d.draft = "typing"
        XCTAssertFalse(d.historyUp(msgs))
        XCTAssertEqual(d.draft, "typing")
    }

    func testHistoryComesFromTheTranscriptSoItWorksAfterAReopen() {
        // A fresh composer (the dialog reopened) with nothing sent: the transcript's owner messages.
        var c = ChatComposer()
        XCTAssertFalse(c.historyUp([]))
        XCTAssertTrue(c.historyUp(owners(["earlier"])))
        XCTAssertEqual(c.draft, "earlier")
    }

    func testHistoryCollapsesConsecutiveDuplicatesAndIncludesTheQueue() {
        var c = ChatComposer()
        c.draft = "queued one"
        XCTAssertNil(c.submit(working: true))
        let msgs = owners(["a", "b", "b", "c", "c"])
        XCTAssertEqual(c.history(msgs), ["queued one", "c", "b", "a"])
        XCTAssertTrue(c.historyUp(msgs)); XCTAssertEqual(c.draft, "queued one")
        XCTAssertTrue(c.historyUp(msgs)); XCTAssertEqual(c.draft, "c")
        XCTAssertTrue(c.historyUp(msgs)); XCTAssertEqual(c.draft, "b")
    }

    // MARK: following the transcript (s2294)

    func testChatFollowScrollsOnAChangeWhilePinned() {
        var f = ChatFollow()
        f.scrolled(offset: 0, content: 800, viewport: 500)
        f.scrolled(offset: 300, content: 800, viewport: 500)
        let r = f.contentChanged()
        XCTAssertTrue(r.scroll)
        XCTAssertFalse(r.showJump)
        XCTAssertTrue(f.pinned)
    }

    func testChatFollowStaysPinnedWhenContentJumpsByMoreThanAScreen() {
        var f = ChatFollow()
        f.scrolled(offset: 300, content: 800, viewport: 500)
        // A long message arrives: the bottom is now far below, but the owner did not scroll.
        f.scrolled(offset: 300, content: 3000, viewport: 500)
        XCTAssertTrue(f.pinned)
        XCTAssertTrue(f.contentChanged().scroll)
        // The scroll to the bottom lands; still pinned.
        f.scrolled(offset: 2500, content: 3000, viewport: 500)
        XCTAssertTrue(f.pinned)
        XCTAssertFalse(f.showsJump)
    }

    func testChatFollowUnpinsWhenTheOwnerScrollsUpAndRepinsNearTheBottom() {
        var f = ChatFollow()
        f.scrolled(offset: 1500, content: 2000, viewport: 500)
        f.scrolled(offset: 900, content: 2000, viewport: 500)
        XCTAssertFalse(f.pinned)
        let r = f.contentChanged()
        XCTAssertFalse(r.scroll)
        XCTAssertTrue(r.showJump)
        XCTAssertTrue(f.showsJump)
        // A content size change never re-decides.
        f.scrolled(offset: 900, content: 2600, viewport: 500)
        XCTAssertFalse(f.pinned)
        // Back within the threshold of the bottom: pinned, no button.
        f.scrolled(offset: 2100 - ChatFollow.threshold + 4, content: 2600, viewport: 500)
        XCTAssertTrue(f.pinned)
        XCTAssertFalse(f.showsJump)
        // Just outside it, moving up: not pinned.
        f.scrolled(offset: 2100 - ChatFollow.threshold - 10, content: 2600, viewport: 500)
        XCTAssertFalse(f.pinned)
    }

    func testChatFollowSentAndJumpedPinAndScroll() {
        var f = ChatFollow()
        f.scrolled(offset: 1500, content: 2000, viewport: 500)
        f.scrolled(offset: 100, content: 2000, viewport: 500)
        f.contentChanged()
        XCTAssertTrue(f.sent())
        XCTAssertTrue(f.pinned)
        XCTAssertFalse(f.showsJump)
        f.scrolled(offset: 50, content: 2000, viewport: 500)
        f.contentChanged()
        XCTAssertTrue(f.jumped())
        XCTAssertTrue(f.pinned)
        XCTAssertFalse(f.showsJump)
    }

    func testTheModelSendsQueuesAndFlushesOnTheTurnEnd() {
        let model = MonitorModel()
        var sent: [String] = []
        model.sender = { c in if c.raw.path.hasSuffix("/messages") { sent.append(c.raw.json) } }
        model.ownerSessionDialog = 7
        model.ownerSession = OwnerSessionTranscript(json: #"{"session":{"id":7,"state":"open","working":false,"messages":[]}}"#)
        model.chatComposer.draft = "first"
        model.submitChat()
        XCTAssertEqual(sent.count, 1)
        XCTAssertTrue(model.ownerSession?.working == true)
        model.chatComposer.draft = "second"
        model.submitChat()
        XCTAssertEqual(sent.count, 1)
        XCTAssertEqual(model.chatComposer.queued.count, 1)
        var u = Mason_V1_SessionUpdate()
        u.session = 7
        u.working = false
        var m = Mason_V1_ServerMessage()
        m.sessionUpdate = u
        model.apply(m)
        XCTAssertEqual(sent.count, 2)
        XCTAssertTrue(sent[1].contains("second"))
        XCTAssertTrue(model.chatComposer.queued.isEmpty)
    }

    // MARK: controls, header and picker

    func testStopAndEscAreOfferedOnlyWhileAnOpenSessionWorks() {
        func s(_ state: String, working: Bool) -> OwnerSessionTranscript {
            OwnerSessionTranscript(json: #"{"session":{"id":1,"state":"\#(state)","working":\#(working),"messages":[]}}"#)
        }
        XCTAssertTrue(ChatControls.canStop(s("working", working: true)))
        XCTAssertTrue(ChatControls.escapeStops(s("working", working: true)))
        XCTAssertFalse(ChatControls.canStop(s("open", working: false)))
        XCTAssertFalse(ChatControls.escapeStops(s("open", working: false)))
        XCTAssertFalse(ChatControls.canStop(s("ended", working: true)))
        XCTAssertTrue(ChatControls.canChangeSettings(s("open", working: false)))
        XCTAssertFalse(ChatControls.canChangeSettings(s("working", working: true)))
        XCTAssertFalse(ChatControls.canWrite(s("ended", working: false)))
        XCTAssertTrue(ChatControls.canEnd(s("working", working: true)))
        XCTAssertFalse(ChatControls.canStop(OwnerSessionTranscript()))
    }

    func testTheWorkingIndicatorFollowsTheAdapterCapability() {
        var t = OwnerSessionTranscript(json: #"{"session":{"id":1,"state":"working","working":true,"partial":"abc","caps":{"text_deltas":true},"messages":[]}}"#)
        XCTAssertTrue(ChatControls.showsPartial(t))
        XCTAssertFalse(ChatControls.showsWorking(t))
        t.partial = ""
        XCTAssertTrue(ChatControls.showsWorking(t))
        t.caps.textDeltas = false
        t.partial = "x"
        XCTAssertTrue(ChatControls.showsWorking(t))
        t.working = false
        XCTAssertFalse(ChatControls.showsWorking(t))
        XCTAssertFalse(ChatControls.showsPartial(t))
    }

    func testTheHeaderLineNamesTaskProviderModelAccessAndContext() {
        let t = OwnerSessionTranscript(json: Self.everyKind)
        XCTAssertEqual(ChatHeader.line(t, title: "Fix it"), "#12 Fix it · claude · claude-sonnet-x · can edit · 21% context")
        var plain = OwnerSessionTranscript(json: #"{"session":{"id":1,"task":3,"kind":"task","provider":"codex","model":"gpt","access":"","messages":[]}}"#)
        XCTAssertEqual(ChatHeader.line(plain), "#3 · codex · gpt · read-only")
        plain = OwnerSessionTranscript(json: #"{"session":{"id":1,"kind":"health","messages":[]}}"#)
        XCTAssertEqual(ChatHeader.line(plain), "Pipeline health · read-only")
    }

    static let choices = """
    {"accounts":[{"account":"work","provider":"claude","billing":"flat","default_model":"opus","models":["opus","sonnet"],"effort_levels":["low","high"],"read_only":true},
                 {"account":"oc","provider":"opencode","billing":"free","default_model":null,"models":[],"effort_levels":[],"read_only":false}],
     "access":["read_only","write"],"default_access":"read_only"}
    """

    func testThePickerIsBuiltFromTheChoices() {
        let c = ChatChoices(json: Self.choices)
        XCTAssertEqual(c.accounts.map(\.label), ["work (claude)", "oc (opencode)"])
        XCTAssertEqual(c.models(for: "work"), ["", "opus", "sonnet"])
        XCTAssertEqual(c.effortLevels(for: "work"), ["", "low", "high"])
        XCTAssertEqual(c.models(for: "oc"), [""])
        XCTAssertEqual(c.accessOptions(for: "work").map(\.enabled), [true, true])
        // OpenCode has no read-only mode: that choice is off.
        XCTAssertEqual(c.accessOptions(for: "oc").map(\.enabled), [false, true])
        XCTAssertEqual(ChatChoices.modelLabel("", defaultModel: "opus"), "default (opus)")
        XCTAssertEqual(ChatChoices.settingsBody(account: "oc"), #"{"account":"oc"}"#)
        XCTAssertEqual(ChatChoices.settingsBody(model: "", access: "write"), #"{"access":"write","model":""}"#)
    }

    func testTheHistoryListsEndedSessionsNewestFirst() {
        let json = #"{"sessions":[{"id":1,"task":4,"kind":"task","state":"ended","provider":"claude","model":"sonnet","ended_ms":5,"last_activity_ms":5},{"id":2,"task":null,"kind":"health","state":"open","last_activity_ms":9},{"id":3,"task":6,"kind":"task","state":"ended","provider":"codex","model":"","ended_ms":8,"last_activity_ms":8}]}"#
        let e = SessionHistoryEntry.ended(json: json)
        XCTAssertEqual(e.map(\.id), [3, 1])
        XCTAssertEqual(e.map(\.label), ["#6 · codex", "#4 · claude sonnet"])
    }

    func testTheTaskChatSeedsTheComposerWithoutSending() {
        let model = MonitorModel()
        var sent: [String] = []
        model.sender = { c in sent.append(c.raw.path) }
        var r = Mason_V1_CommandResult()
        r.id = "osession-open:12"
        r.ok = true
        r.json = #"{"session":{"id":7,"task":12,"created":true,"draft":"Task #12 failed. Look at it."}}"#
        model.handle(result: r)
        XCTAssertEqual(model.ownerSessionDialog, 7)
        XCTAssertEqual(model.chatComposer.draft, "Task #12 failed. Look at it.")
        XCTAssertFalse(sent.contains { $0.hasSuffix("/messages") })
        // A step running asks for a confirm instead.
        var busy = Mason_V1_CommandResult()
        busy.id = "osession-open:13"
        busy.ok = false
        busy.error = "the task's step is running"
        busy.json = #"{"step_running":true}"#
        model.handle(result: busy)
        XCTAssertEqual(model.chatStepRunning, 13)
    }

    // MARK: choices and suggestions (task 2266)

    private static let cardJSON = ##"{"id":2,"role":"agent","kind":"choices","text":"Which?\n1. A\n2. B","meta":{"question":"Which?","options":[{"label":"A","detail":"first"},{"label":"B"}],"recommended":1,"multi_select":false}}"##

    private func session(_ rows: [String], working: Bool = false, state: String = "open") -> OwnerSessionTranscript {
        OwnerSessionTranscript(json: #"{"session":{"id":7,"state":"\#(state)","working":\#(working),"messages":[\#(rows.joined(separator: ","))]}}"#)
    }

    func testReadMetaParsesChoicesAndSuggestion() throws {
        let s = session([Self.cardJSON, #"{"id":3,"role":"agent","kind":"suggestion","text":"yes","meta":{"text":"yes, go"}}"#])
        let c = try XCTUnwrap(s.messages[0].choices)
        XCTAssertEqual(c.question, "Which?")
        XCTAssertEqual(c.options.map(\.label), ["A", "B"])
        XCTAssertEqual(c.options[0].detail, "first")
        XCTAssertEqual(c.recommended, 1)
        XCTAssertFalse(c.multiSelect)
        XCTAssertEqual(s.messages[1].suggestion, "yes, go")
    }

    func testChoicesRowsCarryTheFirstOwnerRowAfterThemAndSuggestionsAreNotRows() {
        let open = ChatRows.rows(session([Self.cardJSON, #"{"id":3,"role":"agent","kind":"suggestion","text":"x","meta":{"text":"x"}}"#]).messages)
        XCTAssertEqual(open.count, 1)
        guard case .choices(_, let none) = open[0] else { return XCTFail("not a choices row") }
        XCTAssertNil(none)
        let done = ChatRows.rows(session([Self.cardJSON, #"{"id":3,"role":"owner","kind":"owner","text":"B"}"#, #"{"id":4,"role":"owner","kind":"owner","text":"later"}"#]).messages)
        guard case .choices(_, let a) = done[0] else { return XCTFail("not a choices row") }
        XCTAssertEqual(a?.id, 3)
    }

    func testTheCurrentSuggestionPrefersTheRowThenTheRecommendedLabel() {
        let sug = #"{"id":3,"role":"agent","kind":"suggestion","text":"x","meta":{"text":"do B please"}}"#
        XCTAssertEqual(ChatControls.currentSuggestion(session([Self.cardJSON])), "B")
        XCTAssertEqual(ChatControls.currentSuggestion(session([Self.cardJSON, sug])), "do B please")
        XCTAssertEqual(ChatControls.currentSuggestion(session([sug, Self.cardJSON])), "B")
        let owner = #"{"id":9,"role":"owner","kind":"owner","text":"hi"}"#
        XCTAssertNil(ChatControls.currentSuggestion(session([Self.cardJSON, sug, owner])))
        XCTAssertNil(ChatControls.currentSuggestion(session([Self.cardJSON], working: true)))
        XCTAssertNil(ChatControls.currentSuggestion(session([Self.cardJSON], state: "ended")))
        XCTAssertNil(ChatControls.currentSuggestion(session([])))
    }

    func testOnlyTheLatestUnansweredCardTakesClicks() {
        let second = Self.cardJSON.replacingOccurrences(of: #""id":2"#, with: #""id":5"#)
        XCTAssertEqual(ChatControls.openCard(session([Self.cardJSON, second]))?.id, 5)
        XCTAssertNil(ChatControls.openCard(session([Self.cardJSON, #"{"id":6,"role":"owner","kind":"owner","text":"A"}"#])))
        XCTAssertNil(ChatControls.openCard(session([Self.cardJSON], state: "ended")))
    }

    func testTabFillsAnEmptyDraftAndLeavesATypedOneAlone() {
        var c = ChatComposer()
        XCTAssertFalse(c.useSuggestion(nil))
        XCTAssertTrue(c.useSuggestion("do B"))
        XCTAssertEqual(c.draft, "do B")
        XCTAssertEqual(c.submitted, 0, "filled, not sent")
        XCTAssertFalse(c.useSuggestion("other"))
        XCTAssertEqual(c.draft, "do B")
    }

    func testChoosingAnOptionWhileWorkingQueuesItWithTheCard() {
        var c = ChatComposer()
        c.draft = "keep me"
        XCTAssertNil(c.submitAnswer("A", to: 2, working: true))
        XCTAssertEqual(c.draft, "keep me")
        XCTAssertEqual(c.queued.map(\.text), ["A"])
        XCTAssertEqual(c.queued.first?.answers, 2)
        XCTAssertEqual(c.turnEndedMessage()?.answers, 2)
        XCTAssertEqual(c.submitAnswer(" B ", to: 2, working: false), "B")
        XCTAssertNil(c.submitAnswer("  ", to: 2, working: false))
    }
}
