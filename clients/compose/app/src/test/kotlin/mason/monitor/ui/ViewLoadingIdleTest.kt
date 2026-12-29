// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.test.ComposeUiTest
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.runComposeUiTest
import mason.monitor.Motion
import mason.monitor.MonitorModel
import mason.v1.*
import kotlin.test.Test

/** Task #4475: the loading line leaves a test's clock able to go idle. Before it, the awaited cases never ended. */
@OptIn(ExperimentalTestApi::class)
class ViewLoadingIdleTest {
    private val theme = Theme(dark = false, scale = 1.0)
    private var time = 1_000_000L

    /** Home with every view it asks for held except the landing view, which has been awaited for 2 s. */
    private fun model() = MonitorModel(now = { time }).apply {
        connected = true
        apply(View(sidebar = SidebarView()))
        apply(View(home = HomeView(status = "Working")))
        apply(View(releases = ReleasesView()))
        apply(View(task_graph = TaskGraphView()))
        time += 2_000
    }

    private fun ComposeUiTest.show(m: MonitorModel, motion: Motion = Motion()) = setContent {
        CompositionLocalProvider(LocalTheme provides theme, LocalMotion provides motion) { MainPane(m) }
    }

    private fun ComposeUiTest.loading() = onNodeWithTag("loading:landing")

    @Test fun pageWithNoViewAwaitedGoesIdle() = runComposeUiTest {
        val m = model().apply { apply(View(landing = LandingView())) }
        show(m, Motion(enabled = true))
        waitForIdle()
        loading().assertDoesNotExist()
    }

    @Test fun awaitedViewGoesIdleAndArrives() = runComposeUiTest {
        val m = model()
        show(m)
        waitForIdle()
        loading().assertExists()
        runOnUiThread { m.apply(View(landing = LandingView())) }
        waitForIdle()
        loading().assertDoesNotExist()
    }

    /** As in the app: the line counts up by itself, and its timer ends with the view. */
    @Test fun withMotionOnTheTimeCountsUpAndTheTimerEndsWithTheView() = runComposeUiTest {
        val m = model()
        mainClock.autoAdvance = false
        // Reduced, so that no spinner asks for frames of its own.
        show(m, Motion(enabled = true, reduced = true))
        mainClock.advanceTimeByFrame()
        loading().assertExists()
        time += 10_000
        mainClock.advanceTimeBy(1_000)
        loading().assertTextContains("masond is slow to answer", substring = true)
        runOnUiThread { m.apply(View(landing = LandingView())) }
        mainClock.advanceTimeByFrame()
        mainClock.autoAdvance = true
        waitForIdle()
        loading().assertDoesNotExist()
    }
}
