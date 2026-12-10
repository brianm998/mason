// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.toPixelMap
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performMouseInput
import androidx.compose.ui.test.runComposeUiTest
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.unit.dp
import mason.monitor.MonitorModel
import mason.v1.ProviderStatus
import mason.v1.UsageView
import kotlin.test.Test
import kotlin.test.assertFalse
import kotlin.test.assertTrue

/** Task 2260: the Providers cards wrap their text and drag by the handle, drawn offscreen (nothing appears on the screen). */
@OptIn(ExperimentalTestApi::class)
class ProvidersDragUiTest {
    private val theme = Theme(dark = false, scale = 1.0)
    private val long = "A very long account label that cannot fit on one line of a provider card, so it must wrap onto more lines"

    private fun model(vararg labels: Pair<String, String>) = MonitorModel().also { m ->
        m.isOwner = true
        m.usage = UsageView(
            providers = labels.mapIndexed { i, (name, label) ->
                ProviderStatus(name = name, label = label, level = "ok", availability = "accepting", has_priority = true, priority = i + 1L)
            },
        )
    }

    private fun layout(node: androidx.compose.ui.semantics.SemanticsNode): TextLayoutResult {
        val out = mutableListOf<TextLayoutResult>()
        node.config.getOrNull(SemanticsActions.GetTextLayoutResult)?.action?.invoke(out)
        return out.single()
    }

    @Test fun aLongLabelWraps() = runComposeUiTest {
        val m = model("a" to "Short", "b" to long)
        setContent { CompositionLocalProvider(LocalTheme provides theme) { Box(Modifier.width(1000.dp)) { ProvidersPage(m) } } }
        val short = onNodeWithTag("providers:heading:a").fetchSemanticsNode()
        val wrapped = onNodeWithTag("providers:heading:b").fetchSemanticsNode()
        val text = layout(wrapped)
        assertTrue(text.lineCount > 1, "lines: ${text.lineCount}")
        assertFalse(text.hasVisualOverflow, "the label is cut off")
        assertTrue(wrapped.size.height > short.size.height, "${wrapped.size.height} vs ${short.size.height}")
        onNodeWithTag("providers:drag-hint").assertTextEquals("Drag cards to change their priority")
    }

    @Test fun draggingByTheHandleShowsPlaceholderAndGreenStrip() = runComposeUiTest {
        val m = model("a" to "Alpha", "b" to "Beta", "c" to "Gamma")
        setContent { CompositionLocalProvider(LocalTheme provides theme) { Box(Modifier.width(1000.dp)) { ProvidersPage(m) } } }
        onNodeWithTag("providers:handle:c").assertIsDisplayed()
        val handle = onNodeWithTag("providers:handle:c").fetchSemanticsNode().boundsInRoot
        val target = onNodeWithTag("provider-card:b").fetchSemanticsNode().boundsInRoot.center
        val start = Offset(handle.width / 2, handle.height / 2)
        // Press on the handle and move past the drag threshold: the drag starts and the strips show.
        onNodeWithTag("providers:handle:c").performMouseInput {
            moveTo(start)
            press()
            for (k in 1..6) moveTo(start + Offset(-6f * k, 0f))
        }
        waitForIdle()
        onNodeWithTag("providers:placeholder").assertExists()
        onNodeWithTag("providers:strip:2").assertExists()
        // Then on to the middle of the card before: the handle has moved with the card, so aim from where it is now.
        val now = onNodeWithTag("providers:handle:c").fetchSemanticsNode().boundsInRoot.topLeft
        val from = start + Offset(-36f, 0f) + (handle.topLeft - now)
        val end = target - now
        onNodeWithTag("providers:handle:c").performMouseInput {
            for (k in 1..12) moveTo(from + (end - from) * (k / 12f))
        }
        waitForIdle()
        onNodeWithTag("providers:placeholder").assertExists()
        onNodeWithTag("providers:strip:1").assertTextEquals("Increase priority")
        onNodeWithTag("providers:strip:2").assert(!hasText("priority", substring = true))
        val img = onNodeWithTag("providers:strip:1").captureToImage().toPixelMap()
        val px = img[img.width / 20, img.height / 2]
        val ok = theme.ok
        val d = (px.red - ok.red) * (px.red - ok.red) + (px.green - ok.green) * (px.green - ok.green) + (px.blue - ok.blue) * (px.blue - ok.blue)
        assertTrue(d < 0.01f, "the strip is not green: $px vs $ok")
    }}
