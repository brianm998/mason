// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.runComposeUiTest
import androidx.compose.ui.unit.dp
import mason.monitor.MonitorModel
import mason.v1.ProviderStatus
import mason.v1.UsageView
import kotlin.test.Test

/** Task #2581: the provider card's button is disabled and says "Resuming…" while the command is pending. Offscreen: nothing appears on the screen. */
@OptIn(ExperimentalTestApi::class)
class ProviderPendingUiTest {
    @Test fun resumeButtonIsDisabledAndTitledWhilePending() = runComposeUiTest {
        val m = MonitorModel()
        m.connected = true
        m.isOwner = true
        m.sender = {}
        m.usage = UsageView(providers = listOf(ProviderStatus(name = "x", label = "X", level = "ok", availability = "paused")))
        setContent { CompositionLocalProvider(LocalTheme provides Theme(dark = false, scale = 1.0)) { Box(Modifier.width(1000.dp)) { ProvidersPage(m) } } }
        onNodeWithTag("providers:pause:x").assertIsEnabled()
        onNodeWithTag("providers:pause:x").assert(hasText("Resume"))
        m.resumeProvider("x")
        waitForIdle()
        onNodeWithTag("providers:pause:x").assertIsNotEnabled()
        onNodeWithTag("providers:pause:x").assert(hasText("Resuming…"))
    }
}
