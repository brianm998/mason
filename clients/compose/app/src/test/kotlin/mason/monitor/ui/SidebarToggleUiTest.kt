// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.runComposeUiTest
import mason.monitor.*
import mason.v1.*
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertTrue

/** Tasks #2764 and #3054: the window with the sidebar hidden or shown, drawn offscreen. */
@OptIn(ExperimentalTestApi::class)
class SidebarToggleUiTest {
    private fun model() = MonitorModel(MemoryPreferences()).also {
        it.connected = true
        it.header = HeaderView()
    }

    @Test fun hiddenDrawsNoSidebarButKeepsTheButton() = runComposeUiTest {
        val m = model()
        setContent { RootView(m, dark = false) }
        onNodeWithTag("sidebar:home").assertIsDisplayed()
        onNodeWithTag("sidebar-toggle").assertIsDisplayed()
        m.toggleSidebar()
        waitForIdle()
        assertEquals(0, onAllNodesWithTag("sidebar:home").fetchSemanticsNodes().size)
        onNodeWithTag("sidebar-toggle").assertIsDisplayed()
    }

    @Test fun shownToggleIsAtTheSidebarsTrailingTopCornerNotInTheTopBar() = runComposeUiTest {
        val m = model()
        setContent { RootView(m, dark = false) }
        val t = onNodeWithTag("sidebar-toggle").getUnclippedBoundsInRoot()
        val pane = onNodeWithTag("sidebar-pane").getUnclippedBoundsInRoot()
        val bar = onNodeWithTag("top-bar").getUnclippedBoundsInRoot()
        assertTrue(t.left >= pane.left && t.right <= pane.right && t.top >= pane.top && t.bottom <= pane.bottom, "$t not in $pane")
        assertTrue(t.left + t.right > pane.left + pane.right, "not at the trailing side")
        assertTrue(t.top - pane.top < 60.dpValue(), "not at the top")
        assertTrue(t.top >= bar.bottom, "inside the top bar")
        // It does not cover the Home row or the search field.
        val home = onNodeWithTag("sidebar:home").getUnclippedBoundsInRoot()
        assertTrue(home.right <= t.left, "covers the Home row")
        onNodeWithTag("sidebar-toggle").performClick()
        waitForIdle()
        assertTrue(m.sidebarHidden)
    }

    @Test fun hiddenToggleIsAtTheMainPanesLeadingTopCornerAndClickShowsThePanel() = runComposeUiTest {
        val m = model()
        m.toggleSidebar()
        setContent { RootView(m, dark = false) }
        val t = onNodeWithTag("sidebar-toggle").getUnclippedBoundsInRoot()
        val main = onNodeWithTag("main-pane").getUnclippedBoundsInRoot()
        val bar = onNodeWithTag("top-bar").getUnclippedBoundsInRoot()
        assertTrue(t.left >= main.left && t.right <= main.right && t.top >= main.top && t.bottom <= main.bottom, "$t not in $main")
        assertTrue(t.left - main.left < 60.dpValue(), "not at the leading side")
        assertTrue(t.top - main.top < 60.dpValue(), "not at the top")
        assertTrue(t.top >= bar.bottom, "inside the top bar")
        onNodeWithTag("sidebar-toggle").performClick()
        waitForIdle()
        assertFalse(m.sidebarHidden)
    }

    private fun Int.dpValue() = androidx.compose.ui.unit.Dp(this.toFloat())
}
