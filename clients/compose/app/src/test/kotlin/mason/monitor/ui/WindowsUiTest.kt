// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertIsDisplayed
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

    @Test fun aRootViewDrawsItsOwnModelsPage() = runComposeUiTest {
        val r = WindowRegistry()
        val a = r.open().model
        val b = r.open().model
        ready(a); ready(b)
        a.go(Page.Health)
        b.go(Page.Settings)
        setContent { RootView(a, dark = false) }
        onNodeWithTag("sidebar-toggle").assertIsDisplayed()
        // The other window's page is its own; navigating it leaves this one alone.
        b.goBack()
        waitForIdle()
        assertEquals(Page.Health, a.page)
        assertEquals(Page.Home, b.page)
    }

    @Test fun theSecondModelDrawsToo() = runComposeUiTest {
        val r = WindowRegistry()
        r.open()
        val b = r.open().model
        ready(b)
        b.go(Page.Settings)
        setContent { RootView(b, dark = false) }
        onNodeWithTag("sidebar-toggle").assertIsDisplayed()
        assertEquals(Page.Settings, b.page)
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
