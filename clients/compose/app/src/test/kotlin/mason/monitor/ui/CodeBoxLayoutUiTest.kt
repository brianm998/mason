// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.layout.width
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.runComposeUiTest
import androidx.compose.ui.unit.dp
import mason.monitor.MonitorModel
import mason.v1.CardOption
import mason.v1.DecisionCard
import mason.v1.OwnerStep
import kotlin.test.Test
import kotlin.test.assertTrue

/** #2507, offscreen: a long command never runs under the copy icon. */
@OptIn(ExperimentalTestApi::class)
class CodeBoxLayoutUiTest {
    private val theme = Theme(dark = false, scale = 1.0)

    @Test fun longCommandEndsLeftOfTheCopyIcon() = runComposeUiTest {
        val m = MonitorModel()
        val cmd = "x".repeat(300)
        setContent { CompositionLocalProvider(LocalTheme provides theme) { CodeBox(m, cmd, copyTag = "box", modifier = Modifier.width(400.dp)) } }
        val text = onNodeWithTag("box:text").getUnclippedBoundsInRoot()
        val icon = onNodeWithTag("box").getUnclippedBoundsInRoot()
        assertTrue(text.right <= icon.left, "text ${text.right} must end at or left of icon ${icon.left}")
    }

    /** A step by hand (#3785) is text with a chat button, and nothing to copy. */
    @Test fun aStepByHandHasNoCopyControl() = runComposeUiTest {
        val m = MonitorModel()
        val card = DecisionCard(
            ask = "Install it?", hash = "h",
            options = listOf(CardOption(label = "You install it", steps = listOf(
                OwnerStep(host = "any", why = "Install a JDK 21", expect_ = "it is there"),
                OwnerStep(host = "any", run = "ls", why = "look"),
            ))),
        )
        assertTrue(m.openInstructions(3, card, 0))
        setContent { CompositionLocalProvider(LocalTheme provides theme) { InstructionsDialog(m) } }
        onNodeWithTag("instructions-step:0:chat").assertExists()
        onNodeWithTag("instructions-step:0:copy").assertDoesNotExist()
        onNodeWithTag("instructions-step:0:copy-line").assertDoesNotExist()
        onNodeWithTag("instructions-step:1:copy-line").assertExists()
    }
}
