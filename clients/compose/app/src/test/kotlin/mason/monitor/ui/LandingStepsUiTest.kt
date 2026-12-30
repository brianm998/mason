// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.assertContentDescriptionContains
import androidx.compose.ui.unit.dp
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.runComposeUiTest
import mason.monitor.*
import mason.v1.BatchCurrentStep
import mason.v1.BatchDetail
import mason.v1.BatchLine
import mason.v1.BatchStep
import mason.v1.ProjectLanding
import mason.v1.TaskLanding
import kotlin.test.Test

/** #2661: the step strip at the project card, Home's "Landing now" header and the batch page, rendered offscreen. */
@OptIn(ExperimentalTestApi::class)
class LandingStepsUiTest {
    private val theme = Theme(dark = false, scale = 1.0)
    private val t0 = System.currentTimeMillis()

    private fun stuck(id: Long) = BatchLine(
        id = id, project = "web", running = true, phase = "running suites", severity = "stuck",
        severity_reason = "lint made no progress for 31 min", stuck_step = "lint", last_progress_ms = 31 * 60_000L,
        current_step = BatchCurrentStep(id = "lint", name = "lint", index = 3, total = 5, entered_ms = t0 - 31 * 60_000L),
        steps = listOf(
            BatchStep(id = "forming", name = "forming", state = "done", entered_ms = t0 - 40 * 60_000L, left_ms = t0 - 39 * 60_000L, round = 1),
            BatchStep(id = "merging", name = "merging", state = "done", round = 1),
            BatchStep(id = "lint", name = "lint", state = "current", entered_ms = t0 - 31 * 60_000L, round = 1),
            BatchStep(id = "suites", name = "suites", state = "pending"),
            BatchStep(id = "promoting", name = "promoting", state = "pending"),
        ),
    )

    @Test fun aStuckBatchOnTheProjectCard() = runComposeUiTest {
        val model = MonitorModel(MemoryPreferences())
        model.setCardWidth("web", 900.0)
        val card = ProjectLanding(project = "web", batches = listOf(stuck(3)))
        setContent { CompositionLocalProvider(LocalTheme provides theme) { LandingCardRow(model, listOf(card)) } }
        // The card is small (#4282): the steps and the silence are on the batch page.
        onNodeWithTag("landing:batch-card:web").assertContentDescriptionContains("lint made no progress for 31 min", substring = true)
        onNodeWithTag("landing-step-strip:3", useUnmergedTree = true).assertDoesNotExist()
        onNodeWithTag("landing-step:3:lint", useUnmergedTree = true).assertDoesNotExist()
        onNodeWithTag("landing:progress:3", useUnmergedTree = true).assertDoesNotExist()
    }

    @Test fun aNarrowCardFallsBackToStepIOfN() = runComposeUiTest {
        val model = MonitorModel(MemoryPreferences())
        setContent {
            CompositionLocalProvider(LocalTheme provides theme) { Box(Modifier.width(260.dp)) { LandingStepStrip(stuck(3), model.daemonNow()) } }
        }
        onNodeWithTag("landing-step-narrow:3", useUnmergedTree = true).assertTextContains("step 3 of 5 · lint", substring = true)
    }

    @Test fun twoLiveBatchesShowTwoStripsOnOneCard() = runComposeUiTest {
        val model = MonitorModel(MemoryPreferences())
        val card = ProjectLanding(project = "web", batches = listOf(stuck(8), stuck(3)))
        setContent { CompositionLocalProvider(LocalTheme provides theme) { LandingCardRow(model, listOf(card)) } }
        onNodeWithTag("landing:batch-card:web").assertExists()
        onNodeWithTag("landing:batch-card:web:8").assertExists()
        onNodeWithTag("landing-step-strip:3", useUnmergedTree = true).assertDoesNotExist()
        onNodeWithTag("landing-step-strip:8", useUnmergedTree = true).assertDoesNotExist()
    }

    @Test fun anOldDaemonBatchKeepsTodaysCard() = runComposeUiTest {
        val model = MonitorModel(MemoryPreferences())
        val card = ProjectLanding(project = "web", batches = listOf(BatchLine(id = 3, running = true, phase = "running suites", phase_ms = 120_000)))
        setContent { CompositionLocalProvider(LocalTheme provides theme) { LandingCardRow(model, listOf(card)) } }
        onNodeWithTag("landing:batch-card:web").assertExists()
        onNodeWithTag("landing-step-strip:3", useUnmergedTree = true).assertDoesNotExist()
    }

    @Test fun aStuckBatchInHomesLandingNowHeader() = runComposeUiTest {
        val model = MonitorModel(MemoryPreferences())
        val item = TaskLanding(task = 1, key = "#1", title = "t", status = "in_batch", batch = 3)
        setContent { CompositionLocalProvider(LocalTheme provides theme) { LandingItems(model, listOf(item), listOf(stuck(3))) } }
        onNodeWithTag("batchheader:3").assertExists()
        onNodeWithTag("landing-step-strip:3").assertExists()
        onNodeWithTag("landing-step-line:3:0").assertTextContains("lint made no progress", substring = true)
    }

    @Test fun aStuckBatchOnTheBatchPage() = runComposeUiTest {
        val model = MonitorModel(MemoryPreferences())
        model.batchDetail = BatchDetail(batch = stuck(3), steps = stuck(3).steps)
        setContent { CompositionLocalProvider(LocalTheme provides theme) { LandingDetailPage(model, LandingRoute.Batch(3)) } }
        onNodeWithTag("landing-step-strip:3").assertExists()
        onNodeWithTag("landing-step-line:3:0").assertTextContains("lint made no progress", substring = true)
        onNodeWithTag("batch:progress").assertTextContains("Nothing reported for 31 min", substring = true)
        onNodeWithTag("batch:steps").assertExists()
    }
}
