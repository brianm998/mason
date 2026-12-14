// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertTrue

/** Task #2764: the sidebar's hidden state, stored beside its width. */
class SidebarToggleTest {
    @Test fun toggleFlipsAndKeepsTheWidth() {
        val m = MonitorModel(MemoryPreferences())
        m.setSidebarWidth(400.0)
        assertFalse(m.sidebarHidden)
        assertEquals("Hide Sidebar", m.sidebarToggleTitle)
        m.toggleSidebar()
        assertTrue(m.sidebarHidden)
        assertEquals("Show Sidebar", m.sidebarToggleTitle)
        assertEquals(400.0, m.sidebarBase)
        m.toggleSidebar()
        assertFalse(m.sidebarHidden)
        assertEquals(400.0, m.sidebarBase)
    }

    @Test fun aFreshModelReadsItBack() {
        val prefs = MemoryPreferences()
        MonitorModel(prefs).also { it.setSidebarWidth(300.0); it.toggleSidebar() }
        val again = MonitorModel(prefs)
        assertTrue(again.sidebarHidden)
        assertEquals(300.0, again.sidebarBase)
        assertEquals(true, prefs.bool("sidebarHidden"))
    }

    @Test fun aTileClickShowsTheSidebarFirst() {
        val m = MonitorModel(MemoryPreferences())
        m.toggleSidebar()
        m.reveal("queued")
        assertFalse(m.sidebarHidden)
        assertEquals("queued", m.scrollTarget)
    }

    @Test fun pageNavigationLeavesItHidden() {
        val m = MonitorModel(MemoryPreferences())
        m.toggleSidebar()
        m.goHome()
        assertTrue(m.sidebarHidden)
    }
}
