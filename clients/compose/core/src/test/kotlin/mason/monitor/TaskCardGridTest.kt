// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.LandedCard
import kotlin.test.*

/** Task #2222 (the cases of the Swift SectionCardGridTests, #2219): the stage pages' card grid, the pure parts. */
class TaskCardGridTest {
    /** Task #2835: wider cards (a larger text zoom) reflow into fewer columns. */
    @Test fun columnsShrinkWithTheTextZoom() {
        for (size in TaskCardSize.entries) {
            assertTrue(TaskCardGrid.columns(1400.0, size, 1.5) <= TaskCardGrid.columns(1400.0, size, 1.0), size.name)
        }
        assertTrue(TaskCardGrid.columns(1400.0, TaskCardSize.M, 1.5) < TaskCardGrid.columns(1400.0, TaskCardSize.M, 1.0))
        assertTrue(TaskCardGrid.rows(900.0, TaskCardSize.M, 1.5) < TaskCardGrid.rows(900.0, TaskCardSize.M, 1.0))
    }

    @Test fun columnsForAPageWidthAndSize() {
        // n cards and n-1 gaps of 12 fit in n*w + (n-1)*12.
        assertEquals(1, TaskCardGrid.columns(88.0, TaskCardSize.XS))
        assertEquals(1, TaskCardGrid.columns(88.0 * 2 + 12 - 1, TaskCardSize.XS))
        assertEquals(2, TaskCardGrid.columns(88.0 * 2 + 12, TaskCardSize.XS))
        assertEquals(4, TaskCardGrid.columns(900.0, TaskCardSize.M))
        assertEquals(2, TaskCardGrid.columns(900.0, TaskCardSize.XXL))
        assertEquals(1, TaskCardGrid.columns(10.0, TaskCardSize.XXL))
        assertEquals(1, TaskCardGrid.columns(0.0, TaskCardSize.S))
        assertEquals(1, TaskCardGrid.columns(Double.NaN, TaskCardSize.S))
        assertEquals(1, TaskCardGrid.columns(Double.POSITIVE_INFINITY, TaskCardSize.S))
        assertEquals(12.0, TaskCardGrid.GAP)
    }

    @Test fun sizeIsKeptPerPageWithItsOwnDefault() {
        val prefs = MemoryPreferences()
        val m = MonitorModel(prefs)
        val q = TaskCardGrid.sectionView("queued")
        val t = TaskCardGrid.sectionView("testing")
        val d = TaskCardGrid.SECTION_DEFAULT
        assertEquals("section.queued", q)
        assertEquals(TaskCardSize.M, m.taskCardSize(q, fallback = d))
        assertEquals(TaskCardSize.S, m.taskCardSize(TaskCardGrid.LANDED_VIEW, fallback = TaskCardGrid.LANDED_DEFAULT))
        m.stepTaskCardSize(q, true, fallback = d)
        assertEquals(TaskCardSize.L, m.taskCardSize(q, fallback = d))
        assertEquals(TaskCardSize.M, m.taskCardSize(t, fallback = d), "another page keeps its own size")
        assertEquals(TaskCardSize.S, m.taskCardSize(TaskCardGrid.LANDED_VIEW, fallback = TaskCardGrid.LANDED_DEFAULT))
        assertEquals(TaskCardSize.L, MonitorModel(prefs).taskCardSize(q, fallback = d), "kept across launches")
        repeat(10) { m.stepTaskCardSize(q, false, fallback = d) }
        assertEquals(TaskCardSize.XS, m.taskCardSize(q, fallback = d))
        assertFalse(m.canStepTaskCardSize(q, false, fallback = d))
        assertTrue(m.canStepTaskCardSize(q, true, fallback = d))
        // Without a fallback the shared default stays S (the graph and the sidebar).
        assertEquals(TaskCardSize.S, m.taskCardSize("graph"))
    }

    @Test fun landedCardsUseTheSharedCardWithTheirLandedTime() {
        val c = LandedCard(id = 3, key = "T-3", title = "Done thing", landed_ms = 1_000_000)
        val t = TaskCardGrid.landedContent(c, nowMs = 1_000_000 + 5 * 60_000)
        assertEquals("done", t.status)
        assertEquals("T-3", t.key)
        assertEquals(3L, t.id)
        assertEquals("landed 5 min ago", t.activity)
        assertEquals("landed", TaskCardGrid.landedContent(c.copy(landed_ms = 0), 10).activity)
        assertEquals(160.0, TaskCardGrid.landedCardWidth(TaskCardSize.XS))
        assertEquals(TaskCardSize.XXL.width, TaskCardGrid.landedCardWidth(TaskCardSize.XXL))
    }
}
