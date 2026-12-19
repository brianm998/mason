// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.runComposeUiTest
import mason.monitor.LandingPreview
import mason.monitor.MonitorModel
import mason.monitor.TaskCardSize
import mason.v1.LandingView
import mason.v1.ProjectLanding
import mason.v1.TaskLanding
import mason.v1.View
import kotlin.test.Test
import kotlin.test.assertTrue

/** #3166: the Express button on the landing cards and on Home's preview, and the Home card's width. */
@OptIn(ExperimentalTestApi::class)
class LandingExpressButtonUiTest {
    private fun owner(): MonitorModel {
        val m = MonitorModel().also { it.connected = true; it.isOwner = true }
        m.apply(View(landing = LandingView(cards = listOf(ProjectLanding(project = "mason",
            items = listOf(TaskLanding(task = 3, key = "#3", status = "queued", title = "Queued", project = "mason")))))))
        return m
    }

    @Test fun landingCardShowsExpress() = runComposeUiTest {
        val m = owner()
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { LandingCardRow(m, m.landing!!.cards) } }
        onNodeWithTag("express:mason").assertIsDisplayed()
    }

    @Test fun homePreviewShowsExpress() = runComposeUiTest {
        val m = owner()
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { HomeLandingPreview(m) } }
        onNodeWithTag("express:mason").assertIsDisplayed()
    }

    @Test fun homeCardIsAtLeastTwiceATaskCard() {
        assertTrue(LandingPreview.cardMinimumWidth(1.0, 12.0) >= 2 * TaskCardSize.S.width)
    }
}
