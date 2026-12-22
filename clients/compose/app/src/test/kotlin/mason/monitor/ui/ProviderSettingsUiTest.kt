// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.runComposeUiTest
import androidx.compose.ui.unit.dp
import mason.monitor.MonitorModel
import mason.monitor.ProviderModels
import mason.v1.ProviderStatus
import mason.v1.UsageView
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

/** The Provider settings dialog (task 3315), drawn offscreen. */
@OptIn(ExperimentalTestApi::class)
class ProviderSettingsUiTest {
    private val view = """
        {"account":"a","adapter":"claude","shared":true,"shared_text":"shared by every claude account",
         "rows":[
           {"tier":"deep","level":"low","model":"sonnet","effort":"medium","source":"provider file","overrides":[{"project":"star","model":"haiku","effort":""}],"uses":[],"last_7_days":{"sessions":1,"tasks":1,"tokens":10,"share":0.5},"idle":true},
           {"tier":"diagnose","level":"","model":"opus","effort":"","source":"built-in","overrides":[],"uses":[],"idle":false}],
         "models":[{"model":"opus","name":"Opus","cli_default":false},{"model":"sonnet","name":"Sonnet","cli_default":false}]}
    """.trimIndent()

    private fun model(): MonitorModel {
        val m = MonitorModel()
        m.connected = true
        m.isOwner = true
        m.sender = { }
        m.usage = UsageView(providers = listOf(ProviderStatus(name = "a", label = "A", level = "ok", availability = "accepting", sessions_limit = 2)))
        m.providerModels["a"] = ProviderModels.parse(view)!!
        return m
    }

    @Test fun gearOpensDialog() = runComposeUiTest {
        val m = model()
        setContent { CompositionLocalProvider(LocalTheme provides Theme(dark = false, scale = 1.0)) { Box(Modifier.width(1000.dp)) { ProvidersPage(m) } } }
        onNodeWithTag("providers:settings").assertIsDisplayed()
        onNodeWithTag("providers:settings").performClick()
        assertTrue(m.providerSettingsOpen)
        waitForIdle()
        onNodeWithTag("provider-settings:tab:a").assertExists()
        onNodeWithTag("provider-settings:row:deep:low").assertExists()
    }

    @Test fun dialogFitsPhoneWidth() = runComposeUiTest {
        val m = model()
        setContent { CompositionLocalProvider(LocalTheme provides Theme(dark = false, scale = 1.0)) { Box(Modifier.width(360.dp)) { ProviderSettingsContent(m) } } }
        for (tag in listOf("provider-settings:row:deep:low", "provider-settings:name", "provider-settings:model:deep:low", "provider-settings:override:deep:low:star")) {
            val b = onNodeWithTag(tag).getBoundsInRoot()
            assertTrue(b.right <= 360.dp, "$tag ends at ${b.right}, past the phone's 360 dp")
        }
        assertEquals(true, onNodeWithTag("provider-settings:shared").getBoundsInRoot().right <= 360.dp)
    }
}
