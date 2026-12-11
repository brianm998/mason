// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.CommandResult
import mason.v1.OwnerActionBlock
import mason.v1.OwnerActionItem
import mason.v1.TaskDetailView
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue

class OwnerActionTest {
    private fun item(name: String, status: String, scope: String = "repo", ticked: Boolean = false, encode: String = "") =
        OwnerActionItem(name = name, scope = scope, status = status, ticked = ticked, how = "do $name", encode = encode)

    private fun fixture() = TaskDetailView(
        owner_action = listOf(
            item("KEY", "present", encode = "base64"),
            item("TEAM", "missing", scope = "var"),
            item("PUB", "cant_verify"),
            item("Publish", "ticked", scope = "manual", ticked = true),
        ),
    )

    @Test fun ownerActionRowsAndStatusText() {
        val rows = OwnerAction.rows(fixture())
        assertEquals(listOf("Present", "Missing", "Can't verify: tick when done", "Done"), rows.map { it.chip })
        assertEquals(listOf("secret", "variable", "secret", "step"), rows.map { it.kind })
        assertEquals("Encoding: base64", rows[0].encoding)
        assertEquals("", rows[1].encoding)
        assertEquals("do TEAM", rows[1].how)
    }

    @Test fun ownerActionDoneOnlyOnItemsNotDone() {
        assertEquals(listOf(false, true, true, false), OwnerAction.rows(fixture()).map { it.canTick })
    }

    @Test fun ownerActionProgressAndSummary() {
        val d = fixture()
        assertEquals("2 of 4 done", OwnerAction.progressLine(d))
        assertEquals("owner action: 2 of 4 done", OwnerAction.summaryText("owner action", d))
        assertEquals("waiting for #3", OwnerAction.summaryText("waiting for #3", d))
        assertEquals("owner action", OwnerAction.summaryText("owner action", TaskDetailView()))
    }

    @Test fun ownerActionCommandsNameTaskAndItem() {
        val t = OwnerAction.tickRequest(7, "A \"b\"")
        assertEquals("POST", t.method)
        assertEquals("/tasks/7/tick", t.path)
        assertEquals("{\"item\":\"A \\\"b\\\"\"}", t.json)
        assertEquals(7L to "A \"b\"", OwnerAction.parseTickId(t.id))
        val h = OwnerAction.helpRequest(7, "TEAM")
        assertEquals("/tasks/7/help", h.path)
        assertEquals("{\"item\":\"TEAM\"}", h.json)
        assertEquals("{}", OwnerAction.helpRequest(7).json)
    }

    @Test fun ownerActionControlsHiddenOnlyForOwnerActionTask() {
        val o = OwnerAction.controls(fixture())
        assertFalse(o.skipAllTesting || o.runsOn || o.cpu || o.steps || o.stepSquares)
        assertTrue(o.cancel && o.addBlocker)
        val c = OwnerAction.controls(TaskDetailView())
        assertTrue(c.skipAllTesting && c.runsOn && c.cpu && c.steps && c.stepSquares)
    }

    @Test fun ownerActionTickRefusalShowsOnItsRow() {
        val m = MonitorModel()
        val id = OwnerAction.tickRequest(7, "TEAM").id
        m.handleOwnerAction(CommandResult(id = id, ok = false, error = "TEAM is missing"))
        assertEquals("TEAM is missing", m.ownerActionErrors["7:TEAM"])
        m.handleOwnerAction(CommandResult(id = id, ok = true))
        assertNull(m.ownerActionErrors["7:TEAM"])
    }

    @Test fun inlineRunsSplitCodeSpans() {
        assertEquals(listOf(OwnerAction.Run.Plain("a "), OwnerAction.Run.Code("b"), OwnerAction.Run.Plain(" c")), OwnerAction.inlineRuns("a `b` c"))
        assertEquals(listOf(OwnerAction.Run.Plain("a ` b")), OwnerAction.inlineRuns("a ` b"))
        assertEquals(listOf(OwnerAction.Run.Plain("a `` b")), OwnerAction.inlineRuns("a `` b"))
        assertEquals(listOf(OwnerAction.Run.Code("x"), OwnerAction.Run.Code("y")), OwnerAction.inlineRuns("`x``y`"))
        assertEquals(emptyList(), OwnerAction.inlineRuns(""))
    }

    private fun blocksItem() = OwnerActionItem(
        name = "KEY", scope = "repo", status = "missing", can_untick = false,
        blocks = listOf(
            OwnerActionBlock(kind = "text", text = "Open `gh` now"),
            OwnerActionBlock(kind = "command", run = "ls -l", host = "marmot", dir = "~/x"),
            OwnerActionBlock(kind = "edit", file_ = "/a/b.toml", text = "x = 1", action = "replace"),
            OwnerActionBlock(kind = "content", label = "Body", text = "hello"),
        ),
    )

    @Test fun rowsCarryAllFourBlockKinds() {
        val r = OwnerAction.rows(TaskDetailView(owner_action = listOf(blocksItem()))).single()
        assertEquals(1, r.number)
        assertEquals(
            listOf<OwnerAction.Block>(
                OwnerAction.Block.Text(listOf(OwnerAction.Run.Plain("Open "), OwnerAction.Run.Code("gh"), OwnerAction.Run.Plain(" now"))),
                OwnerAction.Block.Command("ls -l", "on marmot in ~/x"),
                OwnerAction.Block.Edit("/a/b.toml", "replace the file with", "x = 1"),
                OwnerAction.Block.Content("Body", "hello"),
            ),
            r.blocks,
        )
        assertEquals("", OwnerAction.caption("", ""))
        assertEquals("on h", OwnerAction.caption("h", ""))
        assertEquals("in d", OwnerAction.caption("", "d"))
        assertEquals("add these lines", (OwnerAction.block(OwnerActionBlock(kind = "edit")) as OwnerAction.Block.Edit).action)
    }

    @Test fun doneOnlyWhenNotDoneAndUndoOnlyWithCanUntick() {
        val d = TaskDetailView(owner_action = listOf(
            item("A", "missing"),
            OwnerActionItem(name = "B", status = "ticked", ticked = true, can_untick = true),
            OwnerActionItem(name = "C", status = "present"),
        ))
        val rows = OwnerAction.rows(d)
        assertEquals(listOf(true, false, false), rows.map { it.canTick })
        assertEquals(listOf(false, true, false), rows.map { it.canUndo })
        assertEquals(listOf(1, 2, 3), rows.map { it.number })
    }

    @Test fun cardCollapsedOnlyWhenDoneAndNotExpanded() {
        val rows = OwnerAction.rows(fixture())
        val done = rows[3]
        val open = rows[1]
        assertTrue(OwnerAction.isCollapsed(done, expanded = false))
        assertFalse(OwnerAction.isCollapsed(done, expanded = true))
        assertFalse(OwnerAction.isCollapsed(open, expanded = false))
    }

    @Test fun untickRequestAndResult() {
        val u = OwnerAction.untickRequest(7, "A \"b\"")
        assertEquals("POST", u.method)
        assertEquals("/tasks/7/untick", u.path)
        assertEquals("{\"item\":\"A \\\"b\\\"\"}", u.json)
        assertEquals(7L to "A \"b\"", OwnerAction.parseTickId(u.id))
        val m = MonitorModel()
        m.handleOwnerAction(CommandResult(id = u.id, ok = false, error = "not allowed"))
        assertEquals("not allowed", m.ownerActionErrors["7:A \"b\""])
        m.handleOwnerAction(CommandResult(id = u.id, ok = true))
        assertNull(m.ownerActionErrors["7:A \"b\""])
    }

    @Test fun closingTextDuringTheGrace() {
        assertNull(OwnerAction.closingText(0, 5_000))
        assertEquals("All done: closes in 12 s", OwnerAction.closingText(17_000, 5_001))
        assertEquals("All done: closes in 0 s", OwnerAction.closingText(1_000, 9_000))
        val d = fixture()
        assertEquals("2 of 4 done", OwnerAction.progressLine(d, 1_000))
        assertEquals("All done: closes in 3 s", OwnerAction.progressLine(d.copy(owner_action_closes_at_ms = 4_000), 1_000))
    }

    @Test fun taskSectionShowsSummaryForOwnerActionTask() {
        val oa = fixture().copy(body = "tick with mason task tick 1", owner_action_summary = "Set up signing")
        assertEquals("Set up signing", OwnerAction.taskText(oa))
        assertEquals("plain body", OwnerAction.taskText(TaskDetailView(body = "plain body", owner_action_summary = "x")))
    }
}
