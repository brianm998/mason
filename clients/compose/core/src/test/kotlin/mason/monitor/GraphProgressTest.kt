// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.CellState
import mason.v1.ProgressCell
import mason.v1.ProgressSource
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

class GraphProgressTest {
    private fun part(done: Int, total: Int, src: ProgressSource) =
        ProgressCell(step = "test", state = CellState.PART, done = done, total = total, total_source = src, done_source = ProgressSource.SOURCE_REPORTED, run = 1)

    @Test fun filledPartialAndEmptyGiveOneQuarterZero() {
        val cells = listOf(
            ProgressCell(step = "develop", state = CellState.FILLED),
            part(50, 200, ProgressSource.SOURCE_REPORTED),
            ProgressCell(step = "land", state = CellState.EMPTY),
        )
        assertEquals(listOf(BarSegment(1f), BarSegment(0.25f), BarSegment(0f)), GraphProgress.segments(cells, "testing"))
    }

    @Test fun historyTotalIsTypical() {
        val s = GraphProgress.segments(listOf(part(50, 200, ProgressSource.SOURCE_HISTORY)), "testing")
        assertEquals(listOf(BarSegment(0.25f, typical = true)), s)
    }

    @Test fun noTotalIsTrackOnlyAndHatchedIsTrack() {
        val cells = listOf(part(5, 0, ProgressSource.SOURCE_NONE), ProgressCell(step = "land", state = CellState.HATCHED))
        assertEquals(listOf(BarSegment(0f), BarSegment(0f)), GraphProgress.segments(cells, "testing"))
    }

    @Test fun noCellsOrFinishedTaskHasNoBar() {
        assertTrue(GraphProgress.segments(emptyList(), "testing").isEmpty())
        for (st in listOf("landed", "failed", "canceled"))
            assertTrue(GraphProgress.segments(listOf(ProgressCell(step = "x", state = CellState.FILLED)), st).isEmpty())
    }

    @Test fun countShowsOnlyFromScaleOnePointFive() {
        val cells = listOf(part(50, 200, ProgressSource.SOURCE_REPORTED))
        assertEquals("", GraphProgress.countLabel(cells, 1.25))
        assertTrue(GraphProgress.countLabel(cells, 1.5).isNotEmpty())
    }
}
