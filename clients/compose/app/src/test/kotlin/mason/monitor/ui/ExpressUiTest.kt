// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.runComposeUiTest
import mason.monitor.ExpressDialog
import mason.monitor.ExpressRow
import mason.monitor.MonitorModel
import mason.v1.LandingView
import mason.v1.ProjectLanding
import mason.v1.View
import kotlin.test.Test
import kotlin.test.assertEquals

/** The Express button and dialog screens, drawn offscreen by Compose's test rule (nothing appears on the screen). */
@OptIn(ExperimentalTestApi::class)
class ExpressUiTest {
    private val rows = listOf(
        ExpressRow(1, "#1", "One", 7, "lands alone", true),
        ExpressRow(3, "#3", "Three", 0, "lands next", true),
    )

    @Test fun dialogScreensAndCheckAll() = runComposeUiTest {
        var d by mutableStateOf(ExpressDialog("mason", rows = rows, runningBatch = 7, batchTasks = listOf(1L)))
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { ExpressDialogView(d) { d = it } } }
        onNodeWithTag("express:question").assertIsDisplayed()
        d = d.copy(screen = ExpressDialog.Screen.LandNow)
        onNodeWithTag("express:check-all").performClick()
        assertEquals(setOf(1L, 3L), d.checked)
    }

    @Test fun cardRendersOneExpressButtonThatOpensTheDialog() = runComposeUiTest {
        val m = MonitorModel().also { it.connected = true; it.isOwner = true }
        m.apply(View(landing = LandingView(cards = listOf(ProjectLanding(project = "mason")))))
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { ExpressButton(m, "mason"); TestingPauseHost(m) } }
        onNodeWithTag("express:mason").performClick()
        assertEquals("mason", m.expressAsk?.project)
        onNodeWithTag("express:dialog").assertIsDisplayed()
    }
}
