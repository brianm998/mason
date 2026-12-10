// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toPixelMap
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertContentDescriptionEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.runComposeUiTest
import mason.monitor.MonitorModel
import mason.monitor.Page
import mason.monitor.ProviderTone
import mason.monitor.TopBarProvider
import mason.v1.ProviderStatus
import mason.v1.UsageView
import kotlin.test.Test
import kotlin.test.assertEquals

/** Task 2189: the top bar's account cards, one per colour, drawn offscreen (nothing appears on the screen). */
@OptIn(ExperimentalTestApi::class)
class TopBarProvidersSnapshotTest {
    private val theme = Theme(dark = false, scale = 1.0)

    private fun accounts() = listOf(
        ProviderStatus(name = "claude", label = "Claude Max", level = "ok", level_text = "Can take work: 5-hour 41%, weekly 22%", has_priority = true, priority = 1),
        ProviderStatus(name = "codex", label = "Codex", level = "low", level_text = "Running low: 5-hour 82%, resets 1 h 10 m", has_priority = true, priority = 2),
        ProviderStatus(name = "api", label = "API", level = "waiting", level_text = "Waiting: 5-hour limit reached.", has_priority = true, priority = 3),
        ProviderStatus(name = "local", label = "Local", level = "", level_text = ""),
    )

    /** The tone whose colour is nearest [c]: the border is antialiased, so exact equality would be brittle. */
    private fun nearestTone(c: Color): ProviderTone = ProviderTone.entries.minBy { t ->
        val k = providerToneColor(theme, t)
        (k.red - c.red) * (k.red - c.red) + (k.green - c.green) * (k.green - c.green) + (k.blue - c.blue) * (k.blue - c.blue)
    }

    @Test fun oneCardPerAccountInItsColour() = runComposeUiTest {
        val cards = TopBarProvider.cards(accounts())
        var density = 1f
        setContent {
            density = LocalDensity.current.density
            CompositionLocalProvider(LocalTheme provides theme) {
                Box(Modifier.testTag("root")) { TopBarProviders(cards, squeeze = false) {} }
            }
        }
        onNodeWithTag("topbar-providers").assertIsDisplayed()
        val img = onNodeWithTag("root").captureToImage().toPixelMap()
        val root = onNodeWithTag("root").fetchSemanticsNode().boundsInRoot
        val want = mapOf("claude" to ProviderTone.GREEN, "codex" to ProviderTone.YELLOW, "api" to ProviderTone.RED, "local" to ProviderTone.GREY)
        for ((name, tone) in want) {
            val node = onNodeWithTag("topbar-provider:$name")
            node.assertIsDisplayed()
            val b = node.fetchSemanticsNode().boundsInRoot
            // The card's left border, half a stroke in, at its vertical middle.
            val x = (b.left - root.left + 0.5f * density).toInt()
            val y = ((b.top + b.bottom) / 2 - root.top).toInt()
            assertEquals(tone, nearestTone(img[x, y]), name)
        }
        onNodeWithTag("topbar-provider:codex").assertContentDescriptionEquals("Codex: Running low: 5-hour 82%, resets 1 h 10 m")
        onNodeWithTag("topbar-provider:local").assertContentDescriptionEquals("Local: Status unknown: no report from this account yet.")
        // Priority order, top to bottom.
        val tops = listOf("claude", "codex", "api", "local").map { onNodeWithTag("topbar-provider:$it").fetchSemanticsNode().boundsInRoot.top }
        assertEquals(tops.sorted(), tops)
    }

    @Test fun aClickOnACardOrTheLabelOpensTheProvidersPage() = runComposeUiTest {
        val m = MonitorModel()
        m.connected = true
        m.usage = UsageView(providers = accounts())
        setContent {
            CompositionLocalProvider(LocalTheme provides theme) {
                TopBarProviders(TopBarProvider.cards(m.usage!!.providers), squeeze = false) { m.go(Page.Usage) }
            }
        }
        onNodeWithTag("topbar-provider:api").performClick()
        assertEquals(Page.Usage, m.page)
        m.go(Page.Home)
        onNodeWithTag("topbar-providers").performClick()
        assertEquals(Page.Usage, m.page)
    }
}
