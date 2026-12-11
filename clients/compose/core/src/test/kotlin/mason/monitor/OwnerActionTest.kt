// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.CommandResult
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
}
