// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertTrue

/** #3056: the page shortcuts after Home, and the Hosts page's address. */
class TopBarShortcutsTest {
    @Test fun hostsPageRoundTrips() {
        assertEquals("mason://hosts", Page.Hosts.url)
        assertEquals(Page.Hosts, Page.from("mason://hosts"))
        assertEquals(Page.Hosts, NavHistory().go(Page.Hosts).current)
    }

    @Test fun needsYouLook() {
        assertEquals(TopBarShortcut.NeedsYouLook(false, null), TopBarShortcut.needsYouLook(0))
        assertEquals(TopBarShortcut.NeedsYouLook(true, "3"), TopBarShortcut.needsYouLook(3))
    }

    @Test fun shortcutsInOrderWithPagesAndHelp() {
        assertEquals(listOf("nav:needs-you", "nav:graph", "nav:timeline", "nav:projects", "nav:hosts"), TopBarShortcut.all.map { it.tag })
        assertEquals(listOf(Page.Section("needs_attention"), Page.Graph, Page.Timeline, Page.Projects, Page.Hosts), TopBarShortcut.all.map { it.page })
        assertEquals("Tasks that need you", TopBarShortcut.all[0].help)
        assertTrue(TopBarShortcut.all[4].isSelected(Page.Hosts))
        assertFalse(TopBarShortcut.all[4].isSelected(Page.Home))
    }
}
