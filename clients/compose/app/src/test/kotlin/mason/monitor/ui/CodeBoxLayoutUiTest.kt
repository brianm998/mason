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
}
