// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.runComposeUiTest
import mason.monitor.MonitorModel
import kotlin.test.Test

/** Task 2194: the header's routing text, drawn offscreen (nothing appears on the screen). */
@OptIn(ExperimentalTestApi::class)
class RoutingPickerSnapshotTest {
    private val theme = Theme(dark = false, scale = 1.0)

    @Test fun showsTheModeAndRendersOffscreen() = runComposeUiTest {
        val model = MonitorModel()
        model.providerRouting = "balanced"
        setContent { CompositionLocalProvider(LocalTheme provides theme) { RoutingPicker(model) } }
        onNodeWithTag("providers:routing").assertIsDisplayed().assertTextEquals("Routing: Balanced")
        onNodeWithTag("providers:routing").captureToImage()
    }
}
