// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.graphics.toPixelMap
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.runComposeUiTest
import androidx.compose.ui.unit.dp
import mason.monitor.*
import mason.v1.*
import kotlin.test.Test

/** Task #2986: the Failed page draws a failed task's decision card inline, offscreen. */
@OptIn(ExperimentalTestApi::class)
class FailedPageTest {
    private val theme = Theme(dark = false, scale = 1.0)

    @Test fun failedPageRendersDecisionCardInline() = runComposeUiTest {
        val m = MonitorModel(MemoryPreferences())
        m.connected = true
        m.isOwner = true
        val card = DecisionCard(ask = "Retry it?", options = listOf(CardOption(label = "Retry", recommended = true), CardOption(label = "Cancel it")), hash = "h1")
        val row = TaskRow(id = 1, key = "#1", project = "mason", title = "Task 1", state = "failed", allowed_actions = listOf("answer", "retry", "cancel"))
        m.home = HomeView(failed = listOf(AttentionItem(task = row, card = card, failure = "tests red")))
        setContent { CompositionLocalProvider(LocalTheme provides theme) { Box(Modifier.width(700.dp)) { SectionPage(m, "failed") } } }
        onNodeWithTag("failed:1").assertIsDisplayed()
        onNodeWithTag("card:1").assertIsDisplayed()
        onNodeWithTag("card:1:option:1").assertIsDisplayed()
        onNodeWithTag("card:1:option:2").assertIsDisplayed()
    }

    /** Task 4302: an answered card that waits shows the pick as chosen and offers to stop waiting.
     *  Set DIAGNOSIS_SNAPSHOT_DIR to keep the picture, drawn offscreen. */
    @Test fun anAnsweredCardThatWaitsShowsTheChosenOption() = runComposeUiTest {
        val m = MonitorModel(MemoryPreferences())
        m.connected = true
        m.isOwner = true
        val sent = mutableListOf<Command>()
        m.sender = { sent += it }
        val card = DecisionCard(
            ask = "Hold this task until the other task's fix lands?",
            why = "The red test belongs to another task, which already has a fix on its way.",
            options = listOf(
                CardOption(label = "Hold this task until #4554 lands, then resubmit unchanged, without changing the code here or asking for a waiver", recommended = true),
                CardOption(label = "Change the code here"),
            ),
            hash = "w",
            waiting = CardWait(option = 1, tasks = listOf(4554L), text = "Option 1 chosen, waits for #4554 to land"),
        )
        setContent { CompositionLocalProvider(LocalTheme provides theme) { Box(Modifier.width(420.dp).testTag("shot")) { DecisionCardView(m, 9, card) } } }
        onNodeWithTag("card:9:waiting").assertIsDisplayed()
        onNodeWithTag("card:9:option:1").assertIsDisplayed()
        onNodeWithTag("card:9:option:2").assertIsDisplayed()
        System.getenv("DIAGNOSIS_SNAPSHOT_DIR")?.let { dir ->
            val map = onNodeWithTag("shot").captureToImage().toPixelMap()
            val img = java.awt.image.BufferedImage(map.width, map.height, java.awt.image.BufferedImage.TYPE_INT_ARGB)
            for (y in 0 until map.height) for (x in 0 until map.width) img.setRGB(x, y, map[x, y].toArgb())
            java.io.File(dir).mkdirs()
            javax.imageio.ImageIO.write(img, "png", java.io.File(dir, "waiting-card-compose.png"))
        }
        onNodeWithTag("card:9:drop-wait").performClick()
        kotlin.test.assertTrue(sent.single().answer!!.cancel_wait)
    }
}
