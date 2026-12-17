// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performKeyInput
import androidx.compose.ui.test.performTextReplacement
import androidx.compose.ui.test.pressKey
import androidx.compose.ui.test.runComposeUiTest
import mason.monitor.MonitorModel
import mason.monitor.SettingsPayload
import mason.monitor.SettingsSnapshot
import mason.v1.Command
import kotlin.test.Test
import kotlin.test.assertEquals

/** Click-to-type number entry on the in-flight cap row, drawn offscreen (nothing appears on the screen). */
@OptIn(ExperimentalTestApi::class)
class NumberEntryUiTest {
    private fun ui(sent: MutableList<Command>, test: androidx.compose.ui.test.ComposeUiTest.() -> Unit) = runComposeUiTest {
        val m = MonitorModel()
        m.connected = true
        m.isOwner = true
        m.sender = { sent += it }
        setContent {
            CompositionLocalProvider(LocalTheme provides Theme(dark = false, scale = 1.0)) {
                InFlightBody(m, SettingsSnapshot.InFlight(cap = 25, takingSlots = 3, held = 0))
            }
        }
        test()
    }

    private fun bodies(sent: List<Command>) = sent.mapNotNull { it.raw?.json }

    @Test fun typingANumberAndEnterSendsItOnce() {
        val sent = mutableListOf<Command>()
        ui(sent) {
            onNodeWithTag("settings:in-flight:cap:value").performClick()
            onNodeWithTag("settings:in-flight:cap:field").performTextReplacement("60")
            onNodeWithTag("settings:in-flight:cap:field").performKeyInput { pressKey(Key.Enter) }
            waitForIdle()
        }
        assertEquals(listOf(SettingsPayload.inFlightCap(60)), bodies(sent))
    }

    @Test fun escapeSendsNothing() {
        val sent = mutableListOf<Command>()
        ui(sent) {
            onNodeWithTag("settings:in-flight:cap:value").performClick()
            onNodeWithTag("settings:in-flight:cap:field").performTextReplacement("60")
            onNodeWithTag("settings:in-flight:cap:field").performKeyInput { pressKey(Key.Escape) }
            waitForIdle()
            onNodeWithTag("settings:in-flight:cap:value").assertExists()
        }
        assertEquals(emptyList(), bodies(sent))
    }

    @Test fun anOutOfRangeNumberIsNotSentAndShowsTheRange() {
        val sent = mutableListOf<Command>()
        ui(sent) {
            onNodeWithTag("settings:in-flight:cap:value").performClick()
            onNodeWithTag("settings:in-flight:cap:field").performTextReplacement("500")
            onNodeWithTag("settings:in-flight:cap:field").performKeyInput { pressKey(Key.Enter) }
            waitForIdle()
            onNodeWithTag("settings:in-flight:cap:hint").assertExists()
            onNodeWithTag("settings:in-flight:cap:field").assertExists()
        }
        assertEquals(emptyList(), bodies(sent))
    }
}
