// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.runComposeUiTest
import mason.monitor.MonitorModel
import mason.v1.HeaderView
import kotlin.test.Test
import kotlin.test.assertTrue

/** #2985: a spoken row shows the speaker mark before its title, drawn offscreen by Compose's test rule. */
@OptIn(ExperimentalTestApi::class)
class SpokenRowTest {
    @Test fun spokenRowShowsSpeakerBeforeTitle() = runComposeUiTest {
        val m = MonitorModel().also { it.connected = true; it.header = HeaderView() }
        m.announcer.handleClaim(
            """{"speaker":true,"announcements":[{"key":"landed:3","kind":"landed","sentence":"Task 3 landed.","title":"Task 3 landed.","target":"mason://task/3","speech":true,"sound":false}]}""",
        )
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { BannersView(m) } }
        val marker = onNodeWithTag("spoken-marker").getBoundsInRoot()
        val title = onNodeWithTag("spoken:landed:3-text").getBoundsInRoot()
        assertTrue(marker.right <= title.left, "marker $marker is not before the title $title")
    }
}
