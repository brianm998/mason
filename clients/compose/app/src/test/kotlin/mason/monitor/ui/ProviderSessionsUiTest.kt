// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.runComposeUiTest
import androidx.compose.ui.unit.dp
import mason.monitor.MonitorModel
import mason.v1.ProviderStatus
import mason.v1.UsageView
import kotlin.test.Test
import kotlin.test.assertEquals

/** Task #2829: each provider card steps its own session limit; the total line has no stepper. Offscreen. */
@OptIn(ExperimentalTestApi::class)
class ProviderSessionsUiTest {
    @Test fun eachCardHasItsStepperAndTheTotalLineHasNone() = runComposeUiTest {
        val m = MonitorModel()
        m.connected = true
        m.isOwner = true
        val sent = mutableListOf<mason.v1.Command>()
        m.sender = { sent += it }
        m.usage = UsageView(providers = listOf(
            ProviderStatus(name = "a", label = "A", level = "ok", availability = "accepting", sessions_limit = 4),
            ProviderStatus(name = "b", label = "B", level = "ok", availability = "accepting", sessions_limit = 2),
        ))
        setContent { CompositionLocalProvider(LocalTheme provides Theme(dark = false, scale = 1.0)) { Box(Modifier.width(1000.dp)) { ProvidersPage(m) } } }
        for (n in listOf("a", "b")) {
            onNodeWithTag("providers:sessions:decrease:$n").assertExists()
            onNodeWithTag("providers:sessions:increase:$n").assertExists()
        }
        onNodeWithTag("sessions").assert(hasText("Sessions in use, all providers: 0 of 0"))
        onAllNodesWithTag("sessions:increase").assertCountEquals(0)
        onAllNodesWithTag("sessions:decrease").assertCountEquals(0)
        onNodeWithTag("providers:sessions:increase:b").performClick()
        val limits = sent.mapNotNull { it.set_limit }
        assertEquals("llm:b", limits.single().resource)
        assertEquals(3, limits.single().units)
    }
}
