// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import kotlin.test.*

/** Task #2990 (the cases of the Swift TaskCardAutoSizeTests): the Auto card size, the pure parts. */
class TaskCardAutoSizeTest {
    @Test fun fewCardsInALargeSpaceGetTheLargestSize() {
        assertEquals(TaskCardSize.XXL, TaskCardGrid.autoSize(3, 1200.0, 800.0))
        assertEquals(TaskCardSize.XXL, TaskCardGrid.autoSize(1, 400.0, 300.0))
    }

    @Test fun manyCardsGetSmallerSizes() {
        val few = TaskCardGrid.autoSize(3, 1000.0, 600.0)
        val some = TaskCardGrid.autoSize(40, 1000.0, 600.0)
        val many = TaskCardGrid.autoSize(200, 1000.0, 600.0)
        assertTrue(few > some && some > many)
        for ((n, s) in listOf(40 to some, 200 to many)) {
            assertTrue(TaskCardGrid.columns(1000.0, s) * TaskCardGrid.rows(600.0, s) >= n)
        }
        val up = some.stepped(1)
        assertTrue(TaskCardGrid.columns(1000.0, up) * TaskCardGrid.rows(600.0, up) < 40)
        assertEquals(TaskCardSize.XXL, TaskCardGrid.autoSize(4, 1000.0, 10.0, minRows = 2))
    }

    @Test fun nothingFitsPicksXsAndScrolls() {
        assertEquals(TaskCardSize.XS, TaskCardGrid.autoSize(5000, 300.0, 200.0))
        assertEquals(TaskCardSize.XS, TaskCardGrid.autoSize(10, 0.0, 0.0))
    }

    @Test fun autoIsTheDefaultAndStoredFixedSizesAreKept() {
        val prefs = MemoryPreferences()
        val v = TaskCardGrid.sectionView("queued")
        val h = TaskCardGrid.homeView("testing")
        prefs.setString("taskCard.size.$h", "L")
        val m = MonitorModel(prefs)
        assertTrue(m.taskCardIsAuto(v, autoDefault = true))
        assertFalse(m.taskCardIsAuto(v))
        assertFalse(m.taskCardIsAuto(h, autoDefault = true), "a kept fixed size stays")
        assertEquals(TaskCardSize.L, m.taskCardSize(h, fallback = TaskCardSize.S))
        m.setTaskCardAuto(h)
        assertTrue(m.taskCardIsAuto(h))
        assertTrue(MonitorModel(prefs).taskCardIsAuto(h))
    }

    @Test fun stepFromAutoStartsAtTheShownSize() {
        val m = MonitorModel(MemoryPreferences())
        val v = TaskCardGrid.sectionView("queued")
        m.reportTaskCardAutoSize(v, TaskCardSize.L)
        m.stepTaskCardSize(v, true, fallback = TaskCardSize.M, autoDefault = true)
        assertFalse(m.taskCardIsAuto(v, autoDefault = true))
        assertEquals(TaskCardSize.XL, m.taskCardSize(v, fallback = TaskCardSize.M))
        m.setTaskCardAuto(v)
        m.stepTaskCardSize(v, false, fallback = TaskCardSize.M, autoDefault = true)
        assertEquals(TaskCardSize.M, m.taskCardSize(v, fallback = TaskCardSize.M), "from the reported L down one")
    }

    @Test fun sameInputsGiveTheSameSize() {
        assertEquals(TaskCardGrid.autoSize(17, 833.0, 411.0), TaskCardGrid.autoSize(17, 833.0, 411.0))
        val hold = TaskCardAutoHold()
        assertEquals(TaskCardSize.L, hold.update(TaskCardSize.L, 5))
        assertEquals(TaskCardSize.L, hold.update(TaskCardSize.M, 5), "one differing pass is held")
        assertEquals(TaskCardSize.L, hold.update(TaskCardSize.L, 5))
        assertEquals(TaskCardSize.L, hold.update(TaskCardSize.M, 5))
        assertEquals(TaskCardSize.M, hold.update(TaskCardSize.M, 5), "two in a row change it")
        assertEquals(TaskCardSize.XS, hold.update(TaskCardSize.XS, 6), "a new count changes it at once")
    }
}
