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
import kotlin.test.assertEquals
import mason.v1.ServerMessage
import mason.v1.CommandResult
import mason.v1.Command
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.assertIsFocused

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

    @Test fun stopAsksWhileSessionsRunAndARefusalIsShownByTheButton() = runComposeUiTest {
        val m = MonitorModel()
        val sent = mutableListOf<Command>()
        m.connected = true
        m.isOwner = true
        m.sender = { sent += it }
        m.usage = UsageView(providers = listOf(ProviderStatus(name = "q", label = "Q", level = "ok", availability = "accepting", location = "local")))
        fun live() = m.apply(ServerMessage(result = CommandResult(
            id = "prov-live", ok = true,
            json = """{"providers":[{"name":"q","up":true,"canControl":true,"serverState":"running","sessionsRunning":1}]}""",
        )))
        fun server() = sent.filter { it.raw?.path?.startsWith("/providers/q/server/") == true }
        live()
        setContent { CompositionLocalProvider(LocalTheme provides Theme(dark = false, scale = 1.0)) { Box(Modifier.width(1000.dp)) { ProvidersPage(m) } } }
        onNodeWithTag("providers:server:q").assert(hasText("Stop server"))

        onNodeWithTag("providers:server:q").performClick()
        onNodeWithTag("providers:server-ask:q").assert(hasText("1 task is using this model."))
        onNodeWithTag("providers:server-ask-finished:q").assert(hasText("Stop when it has finished")).assertIsFocused()
        onNodeWithTag("providers:server-ask-cancel:q").performClick()
        onNodeWithTag("providers:server-ask:q").assertDoesNotExist()
        assertEquals(0, server().size)

        onNodeWithTag("providers:server:q").performClick()
        onNodeWithTag("providers:server-ask-now:q").performClick()
        waitForIdle()
        assertEquals("{\"now\":true}", server().last().raw?.json)
        onNodeWithTag("providers:server:q").assertIsNotEnabled()
        onNodeWithTag("providers:server:q").assert(hasText("Stopping…"))
        m.apply(ServerMessage(result = CommandResult(id = server().last().id, ok = false, error = "no such server")))
        waitForIdle()
        onNodeWithTag("providers:server-error:q").assert(hasText("no such server"))
        onNodeWithTag("providers:server:q").assertIsEnabled()

        onNodeWithTag("providers:server:q").performClick()
        onNodeWithTag("providers:server-ask-finished:q").performClick()
        waitForIdle()
        assertEquals("{\"now\":false}", server().last().raw?.json)
    }
}
