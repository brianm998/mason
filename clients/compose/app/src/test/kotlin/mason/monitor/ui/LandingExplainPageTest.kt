// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.runComposeUiTest
import mason.monitor.*
import mason.v1.*
import kotlin.test.Test

/** The batch page's Red tests and Suite runs sections, rendered offscreen. */
@OptIn(ExperimentalTestApi::class)
class LandingExplainPageTest {
    private val theme = Theme(dark = false, scale = 1.0)

    @Test fun pageShowsRedTestsAndSuiteRuns() = runComposeUiTest {
        val model = MonitorModel(MemoryPreferences())
        model.batchDetail = BatchDetail(
            batch = BatchLine(id = 7, project = "web", running = true, phase = "fixing"),
            red_tests = listOf(RedTest(suite = "cargo", name = "a::b", rerun = "reproduced", base = "green", outcome = "unresolved")),
            suite_runs = listOf(BatchSuiteRun(suite = "cargo", scope = "narrowed 4 of 90",
                segments = listOf(BatchSuiteSegment(phase = "queued", duration_ms = 1000), BatchSuiteSegment(phase = "run", duration_ms = 3000)))),
        )
        setContent { CompositionLocalProvider(LocalTheme provides theme) { LandingDetailPage(model, LandingRoute.Batch(7)) } }
        onNodeWithTag("batch:red:0").assertExists()
        onNodeWithTag("batch:run:0:bar").assertExists()
    }

    @Test fun olderDaemonShowsNothing() = runComposeUiTest {
        val model = MonitorModel(MemoryPreferences())
        model.batchDetail = BatchDetail(batch = BatchLine(id = 8, project = "web", phase = "fixing"))
        setContent { CompositionLocalProvider(LocalTheme provides theme) { LandingDetailPage(model, LandingRoute.Batch(8)) } }
        onNodeWithTag("batch:red:0").assertDoesNotExist()
    }
}
