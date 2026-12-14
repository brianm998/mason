// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.runComposeUiTest
import mason.monitor.*
import mason.v1.*
import kotlin.test.Test
import kotlin.test.assertEquals

/** Task #2764: the window with the sidebar hidden, drawn offscreen. */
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
        onNodeWithTag("topbar:sidebar-toggle").assertIsDisplayed()
        m.toggleSidebar()
        waitForIdle()
        assertEquals(0, onAllNodesWithTag("sidebar:home").fetchSemanticsNodes().size)
        onNodeWithTag("topbar:sidebar-toggle").assertIsDisplayed()
    }
}
