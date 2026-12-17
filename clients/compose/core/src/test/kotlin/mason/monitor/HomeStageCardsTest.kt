// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.SidebarSection
import kotlin.test.*

/** Home's stage lists: a card size and a fold kept per list, apart from the stage page and the sidebar. */
class HomeStageCardsTest {
    @Test fun homeSizeKeyIsPerStageAndSeparateFromStagePage() {
        val m = MonitorModel(MemoryPreferences())
        assertEquals("home.developing", TaskCardGrid.homeView("developing"))
        assertEquals(TaskCardSize.S, m.taskCardSize(TaskCardGrid.homeView("developing"), fallback = TaskCardGrid.HOME_DEFAULT))
        m.stepTaskCardSize(TaskCardGrid.homeView("developing"), true, fallback = TaskCardGrid.HOME_DEFAULT)
        assertEquals(TaskCardSize.S.stepped(1), m.taskCardSize(TaskCardGrid.homeView("developing"), fallback = TaskCardGrid.HOME_DEFAULT))
        assertEquals(TaskCardSize.S, m.taskCardSize(TaskCardGrid.homeView("testing"), fallback = TaskCardGrid.HOME_DEFAULT))
        assertEquals(TaskCardSize.M, m.taskCardSize(TaskCardGrid.sectionView("developing"), fallback = TaskCardGrid.SECTION_DEFAULT))
    }

    @Test fun homeSectionFoldIsSeparateFromSidebar() {
        val prefs = MemoryPreferences()
        val m = MonitorModel(prefs)
        m.setHomeSectionExpanded("testing", false)
        assertFalse(m.isHomeSectionExpanded("testing"))
        assertTrue(m.isExpanded(SidebarSection(state = "testing")))
        assertTrue(m.isHomeSectionExpanded("developing"))
        assertFalse(MonitorModel(prefs).isHomeSectionExpanded("testing"))
    }

    @Test fun homeSectionDefaultsExpanded() {
        val m = MonitorModel(MemoryPreferences())
        assertTrue(m.isHomeSectionExpanded("review"))
        m.setHomeSectionExpanded("review", false)
        m.setHomeSectionExpanded("review", true)
        assertTrue(m.isHomeSectionExpanded("review"))
    }
}
