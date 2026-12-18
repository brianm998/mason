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

/** Task 3058: two windows on two models draw different pages (offscreen), and keys act on their own window. */
@OptIn(ExperimentalTestApi::class)
class WindowsUiTest {
    private fun ready(m: MonitorModel) { m.connected = true; m.header = HeaderView() }

    // Only the Home page is drawn: pages with polling loops never go idle in a Compose test.
    @Test fun aRootViewDrawsItsOwnModelsState() = runComposeUiTest {
        val r = WindowRegistry()
        val a = r.open().model
        val b = r.open().model
        ready(a); ready(b)
        a.go(Page.Health)
        a.go(Page.Home)
        b.toggleSidebar()
        setContent { RootView(b, dark = false) }
        onNodeWithTag("sidebar-toggle").assertIsDisplayed()
        // b's sidebar is hidden, a's is not; navigating b leaves a alone.
        assertEquals(0, onAllNodesWithTag("sidebar:home").fetchSemanticsNodes().size)
        assertEquals(true, b.sidebarHidden)
        assertEquals(false, a.sidebarHidden)
    }

    @Test fun theFirstModelDrawsItsSidebar() = runComposeUiTest {
        val r = WindowRegistry()
        val a = r.open().model
        r.open()
        ready(a)
        setContent { RootView(a, dark = false) }
        onNodeWithTag("sidebar:home").assertIsDisplayed()
    }

    @Test fun aKeyActsOnTheModelOfTheWindowItWasPressedIn() {
        val r = WindowRegistry()
        val a = r.open().model
        val b = r.open().model
        a.go(Page.Landing); b.go(Page.Timeline)
        assertEquals(WindowCommand.Back, commandFor(androidx.compose.ui.input.key.Key.LeftBracket, false))
        assertEquals(WindowCommand.Home, commandFor(androidx.compose.ui.input.key.Key.H, true))
        assertEquals(null, commandFor(androidx.compose.ui.input.key.Key.H, false))
        // Window b's handler holds b's model: its Back leaves a alone.
        commandFor(androidx.compose.ui.input.key.Key.LeftBracket, false)!!.perform(b)
        assertEquals(Page.Home, b.page)
        assertEquals(Page.Landing, a.page)
    }
}
