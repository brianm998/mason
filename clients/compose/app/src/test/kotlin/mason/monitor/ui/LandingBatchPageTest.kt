// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.doubleClick
import androidx.compose.ui.test.performKeyInput
import androidx.compose.ui.test.performMouseInput
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.pressKey
import androidx.compose.ui.test.requestFocus
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.runComposeUiTest
import mason.monitor.*
import mason.v1.BatchDetail
import mason.v1.BatchLine
import mason.v1.BatchMemberDetail
import mason.v1.FixResult
import mason.v1.BatchStep
import mason.v1.ProjectLanding
import kotlin.test.Test
import kotlin.test.assertEquals

/** Tasks #2988 and #4285: the batch page's sections and the click on a batch card, rendered offscreen. */
@OptIn(ExperimentalTestApi::class)
class LandingBatchPageTest {
    private val theme = Theme(dark = false, scale = 1.0)
    private val t0 = 1_797_415_200_000L

    @Test fun batchPageRendersStepsSection() = runComposeUiTest {
        val model = MonitorModel(MemoryPreferences())
        model.batchDetail = BatchDetail(
            batch = BatchLine(id = 7, project = "web", running = true, phase = "fixing"),
            steps = listOf(
                BatchStep(id = "forming", name = "forming", state = "done", entered_ms = t0, left_ms = t0 + 30_000, round = 1),
                BatchStep(id = "fixing", name = "fixing (fix-forward)", state = "current", entered_ms = t0 + 30_000, round = 1),
            ),
        )
        setContent { CompositionLocalProvider(LocalTheme provides theme) { LandingDetailPage(model, LandingRoute.Batch(7)) } }
        onNodeWithTag("batch:steps").assertExists()
        onNodeWithTag("batch:step:0").assertExists()
        onNodeWithTag("batch:step:1").assertExists()
    }

    @Test fun batchPageShowsTaskCardsAndRepairs() = runComposeUiTest {
        val model = MonitorModel(MemoryPreferences())
        model.batchDetail = BatchDetail(
            batch = BatchLine(id = 7, project = "web", phase = "landed", tasks = listOf(1L, 2L), landed = listOf(1L), parked = listOf(2L)),
            members = listOf(BatchMemberDetail(task = 1, title = "One", standing = "landed"), BatchMemberDetail(task = 2, title = "Two", standing = "parked by blame")),
            fix_results = listOf(FixResult(round = 1, attempt = 1, outcome = "still red")),
            base_tip = "abc",
        )
        setContent { CompositionLocalProvider(LocalTheme provides theme) { LandingDetailPage(model, LandingRoute.Batch(7)) } }
        onNodeWithTag("batch-section:Tasks").assertExists()
        onNodeWithTag("batch:task:1").assertExists()
        onNodeWithTag("batch:task:2").assertExists()
        onNodeWithTag("batch:group:parked").assertExists()
        onNodeWithTag("batch-section:Repairs").assertExists()
        onNodeWithText("Repair, round 1, attempt 1: still red").assertExists()
        onNodeWithTag("batch-section:Happening now").assertDoesNotExist()
        onNodeWithTag("batch:column:right").assertExists()
    }

    @Test fun tappingBatchCardOpensBatchPage() = runComposeUiTest {
        val model = MonitorModel(MemoryPreferences())
        val card = ProjectLanding(project = "web", batches = listOf(BatchLine(id = 3, running = true, phase = "running suites")))
        setContent {
            CompositionLocalProvider(LocalTheme provides theme) { LandingCardRow(model, listOf(card)) }
        }
        val before = model.page
        onNodeWithTag("landing:batch-card:web").performClick()
        waitForIdle()
        assertEquals(before, model.page, "a single click does nothing")
        // Past the double-click time, so the click above is not the first half of one.
        mainClock.advanceTimeBy(1_000)
        onNodeWithTag("landing:batch-card:web").performMouseInput { doubleClick() }
        waitForIdle()
        assertEquals(LandingCards.batchRoute(3), model.page)
        model.go(before)
        onNodeWithTag("landing:batch-card:web").performSemanticsAction(SemanticsActions.OnClick)
        assertEquals(LandingCards.batchRoute(3), model.page)
        model.go(before)
        onNodeWithTag("landing:batch-card:web").requestFocus()
        onNodeWithTag("landing:batch-card:web").performKeyInput { pressKey(Key.Enter) }
        assertEquals(LandingCards.batchRoute(3), model.page)
    }
}
