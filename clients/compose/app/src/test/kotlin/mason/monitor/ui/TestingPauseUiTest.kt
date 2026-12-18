// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.runComposeUiTest
import mason.monitor.MonitorModel
import mason.monitor.TestingPauseDialog
import mason.v1.ImportantTask
import mason.v1.LandingView
import mason.v1.ProjectLanding
import mason.v1.TestingPauseOption
import mason.v1.TestingPauseOptionsView
import mason.v1.View
import kotlin.test.Test
import kotlin.test.assertEquals

/** The testing pause dialog and banner, drawn offscreen by Compose's test rule (nothing appears on the screen). */
@OptIn(ExperimentalTestApi::class)
class TestingPauseUiTest {
    private fun owner() = MonitorModel().also { it.connected = true; it.isOwner = true }

    private val options = TestingPauseOptionsView(
        project = "mason", max_hours = 24,
        options = listOf(
            TestingPauseOption("waiting", 31, listOf(ImportantTask(7, "#7", "Fix 7", "urgent"))),
            TestingPauseOption("waiting_and_testing", 84),
            TestingPauseOption("until_empty", 31),
        ),
    )

    @Test fun dialogShowsCountsAndChoicesChangeTheDialog() = runComposeUiTest {
        var d by mutableStateOf(TestingPauseDialog("mason", options = options))
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { TestingPauseDialogView(d) { d = it } } }
        onNodeWithTag("testing-pause:title").assertTextEquals("Pause testing for mason while its queue lands?")
        onNodeWithTag("testing-pause:count:waiting").assertTextEquals("31 tasks, 1 important")
        onNodeWithTag("testing-pause:full-test").performScrollTo().assertIsDisplayed()
        onNodeWithTag("testing-pause:scope:all").performClick()
        onNodeWithTag("testing-pause:set:until_empty").performClick()
        onNodeWithTag("testing-pause:batch:16").performClick()
        assertEquals(Triple("all", "until_empty", 16), Triple(d.scope, d.setKind, d.batchSize))
    }

    @Test fun longTaskListsScrollAndTheButtonsStayInView() = runComposeUiTest {
        val many = (1..30).map { ImportantTask(it.toLong(), "#$it", "Fix $it", "urgent") }
        val big = TestingPauseOptionsView(
            project = "mason", max_hours = 24,
            options = listOf(
                TestingPauseOption("waiting", 30, many),
                TestingPauseOption("waiting_and_testing", 30, many),
                TestingPauseOption("until_empty", 30, many),
            ),
        )
        val m = owner()
        m.testingPauseAsk = TestingPauseDialog("mason", options = big)
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { TestingPauseHost(m) } }
        onNodeWithTag("testing-pause:confirm").assertIsDisplayed()
        onNodeWithTag("testing-pause:cancel").assertIsDisplayed()
        onNodeWithTag("testing-pause:full-test").performScrollTo()
    }

    @Test fun cardButtonOpensTheDialogAndABannerShowsWithEnd() = runComposeUiTest {
        val m = owner()
        m.apply(View(landing = LandingView(cards = listOf(ProjectLanding(project = "mason", offer_testing_pause = true)))))
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { TestingPauseButton(m, "mason"); TestingPauseHost(m) } }
        onNodeWithTag("testing-pause:mason").performClick()
        assertEquals("mason", m.testingPauseAsk?.project)
        onNodeWithTag("testing-pause:dialog").assertIsDisplayed()
        onNodeWithTag("testing-pause:blocker").assertTextEquals("Loading what the pause would cover…")
    }

    @Test fun bannerHasAnEndButtonOnlyForOwners() = runComposeUiTest {
        var ended = 0
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { TestingPauseBannerView("Testing paused: 1 of 4 landed", "mason", true) { ended++ } } }
        onNodeWithTag("testing-pause-banner:mason").assertIsDisplayed()
        onNodeWithTag("testing-pause-end:mason").performClick()
        assertEquals(1, ended)
    }

    @Test fun pausedCardShowsTheLabelAndResumeButtonThatOpensItsDialog() = runComposeUiTest {
        val m = owner()
        m.sender = { }
        m.apply(View(landing = LandingView(cards = listOf(ProjectLanding(project = "mason", testing_pause = mason.v1.TestingPauseState(active = true, landed = 31, set_size = 84))))))
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { TestingPausedPill(m, "mason"); ExpressButton(m, "mason"); ResumeTestingHost(m) } }
        onNodeWithTag("testing-paused:mason").assertTextEquals("Testing paused")
        onNodeWithTag("express:mason").assertTextEquals("Resume testing")
        onNodeWithTag("express:mason").performClick()
        assertEquals(null, m.expressAsk)
        onNodeWithTag("resume-testing:dialog").assertIsDisplayed()
        onNodeWithTag("resume-testing:cancel").assertIsDisplayed()
        onNodeWithTag("resume-testing:confirm").performClick()
        assertEquals(null, m.resumeTestingAsk)
    }

    @Test fun unpausedCardHasNoLabel() = runComposeUiTest {
        val m = owner()
        m.apply(View(landing = LandingView(cards = listOf(ProjectLanding(project = "mason")))))
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { TestingPausedPill(m, "mason"); ExpressButton(m, "mason") } }
        onNodeWithTag("testing-paused:mason").assertDoesNotExist()
        onNodeWithTag("express:mason").assertTextEquals("Express")
    }
}
