// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.CellState
import mason.v1.CheckLine
import mason.v1.ProgressCell
import mason.v1.ProgressSub
import mason.v1.TaskBadge
import mason.v1.TodoItem
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNotNull
import kotlin.test.assertNull

class TaskBadgeStyleTest {
    @Test fun unsetOrKindlessBadgeIsNull() {
        assertNull(TaskBadgeStyle.of(null))
        assertNull(TaskBadgeStyle.of(TaskBadge()))
    }

    @Test fun iconPerKind() {
        val want = mapOf("quiet" to TaskBadgeStyle.Icon.ZZZ, "waiting_long" to TaskBadgeStyle.Icon.HOURGLASS,
            "slow" to TaskBadgeStyle.Icon.CLOCK, "circling" to TaskBadgeStyle.Icon.REPEAT,
            "needs_you" to TaskBadgeStyle.Icon.QUESTION, "held" to TaskBadgeStyle.Icon.PAUSE, "other" to TaskBadgeStyle.Icon.EXCLAMATION)
        for ((k, i) in want) assertEquals(i, TaskBadgeStyle.of(TaskBadge(kind = k))?.icon, k)
    }

    @Test fun levelPerWordAndUnknownIsInfo() {
        assertEquals(TaskBadgeStyle.Level.WARN, TaskBadgeStyle.level("warn"))
        assertEquals(TaskBadgeStyle.Level.ACT, TaskBadgeStyle.level("act"))
        assertEquals(TaskBadgeStyle.Level.INFO, TaskBadgeStyle.level("info"))
        assertEquals(TaskBadgeStyle.Level.INFO, TaskBadgeStyle.level("surprise"))
        assertEquals(TaskBadgeStyle.Level.INFO, TaskBadgeStyle.of(TaskBadge(kind = "held", level = ""))?.level)
    }

    @Test fun countIsOnlyWhenOthersFire() {
        assertNull(TaskBadgeStyle.of(TaskBadge(kind = "slow"))?.count)
        assertEquals(3, TaskBadgeStyle.of(TaskBadge(kind = "slow", also = listOf("quiet", "circling")))?.count)
    }

    @Test fun spokenAndHoverLinesLeadWithTextThenDetail() {
        val b = assertNotNull(TaskBadgeStyle.of(TaskBadge(kind = "quiet", text = "No output", detail = "Usually 3 min")))
        assertEquals("No output. Usually 3 min", b.spoken)
        assertEquals(listOf("No output", "Usually 3 min"), b.hoverLines)
        val c = assertNotNull(TaskBadgeStyle.of(TaskBadge(kind = "quiet", text = "No output")))
        assertEquals("No output", c.spoken)
        assertEquals(listOf("No output"), c.hoverLines)
    }

    // --- the bar: ticks, current item fill, tip ---

    private fun develop(done: Int, of: Int, check: CheckLine? = null, sub: ProgressSub? = null, updated: Long = 0, stale: Long = 0) =
        ProgressCell(step = "develop", state = CellState.PART, run = 1,
            todo = (0 until of).map { TodoItem(text = "t$it", status = if (it < done) "done" else "pending") },
            checks = listOfNotNull(check), subs = listOfNotNull(sub), updated_at_ms = updated, stale_after_ms = stale)

    @Test fun ticksAreOnePerItemBoundary() {
        val seg = GraphProgress.segments(listOf(develop(1, 4)), "developing").single()
        assertEquals(listOf(0.25f, 0.5f, 0.75f), seg.ticks)
        assertEquals(0.25f, seg.fraction)
        assertEquals(emptyList(), GraphProgress.segments(listOf(develop(0, 1)), "developing").single().ticks)
    }

    @Test fun openCheckCountFillsTheCurrentItem() {
        val open = CheckLine(n = 1, result = "")
        val sub = ProgressSub(done = 50, total = 100)
        val seg = GraphProgress.segments(listOf(develop(1, 4, open, sub)), "developing").single()
        assertEquals(0.375f, seg.fraction)
        // A closed check, or no count, leaves the item empty: never an estimate.
        assertEquals(0.25f, GraphProgress.segments(listOf(develop(1, 4, CheckLine(n = 1, result = "green"), sub)), "developing").single().fraction)
        assertEquals(0.25f, GraphProgress.segments(listOf(develop(1, 4, open, null)), "developing").single().fraction)
    }

    @Test fun otherStepsHaveNoTicks() {
        val c = ProgressCell(step = "test", state = CellState.PART, run = 1, todo = listOf(TodoItem(status = "done"), TodoItem()))
        assertEquals(emptyList(), GraphProgress.segments(listOf(c), "testing").single().ticks)
    }

    @Test fun tipSitsAtTheFillEdgeOrTheLeftWithNoTotal() {
        assertEquals(0.25f, GraphProgress.segments(listOf(develop(1, 4, updated = 1000, stale = 300)), "developing").single().tip?.position)
        val bare = ProgressCell(step = "test", state = CellState.PART, run = 1, updated_at_ms = 1000, stale_after_ms = 300)
        assertEquals(0f, GraphProgress.segments(listOf(bare), "testing").single().tip?.position)
        assertNull(GraphProgress.segments(listOf(develop(1, 4)), "developing").single().tip)
    }

    @Test fun tipFadesOverStaleAfterAndFlashesBriefly() {
        val tip = BarTip(0.5f, updatedAtMs = 1000, staleAfterMs = 400)
        assertEquals(1f, tip.opacity(1000))
        assertEquals(0.5f, tip.opacity(1200))
        assertEquals(0f, tip.opacity(5000))
        assertEquals(1f, tip.opacity(500))
        assertEquals(0f, BarTip(0f, 0, 400).opacity(10))
        assertEquals(true, tip.flashing(1100, reduceMotion = false))
        assertEquals(false, tip.flashing(1100, reduceMotion = true))
        assertEquals(false, tip.flashing(1000 + BarTip.FLASH_MS, reduceMotion = false))
    }
}
