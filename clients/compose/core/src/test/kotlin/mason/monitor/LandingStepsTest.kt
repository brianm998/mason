// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.BatchCurrentStep
import mason.v1.BatchLine
import mason.v1.BatchProgress
import mason.v1.BatchStep
import mason.v1.ProjectLanding
import mason.v1.TaskLanding
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

/** #2661: the step strip model, the same cases as the Swift monitor's (#2660). */
class LandingStepsTest {
    private val t0 = 1_797_415_200_000L
    private fun step(id: String, state: String, round: Int = 1) = BatchStep(id = id, name = id, state = state, round = round)

    private fun batch(steps: List<BatchStep>, cur: BatchCurrentStep? = null, severity: String = "ok", reason: String = "", stuck: String = "") =
        BatchLine(id = 7, running = true, phase = "running suites", steps = steps, current_step = cur,
            severity = severity, severity_reason = reason, stuck_step = stuck)

    private val plain = listOf(
        step("forming", "done"), step("merging", "done"), step("lint", "current"), step("suites", "pending"),
        step("fast", "skipped"), step("promoting", "pending"),
    )

    @Test fun doneCurrentPendingAndSkipped() {
        val m = assertNotNull(LandingSteps.model(batch(plain), t0))
        assertEquals(listOf("forming", "merging", "lint", "suites", "promoting"), m.chips.map { it.id })
        assertEquals(
            listOf(StepChipState.Done, StepChipState.Done, StepChipState.Current, StepChipState.Pending, StepChipState.Pending),
            m.chips.map { it.state },
        )
        assertEquals("lint", m.currentName)
        assertEquals("step 3 of 5", m.narrowText)
        assertEquals(StepStyle.Normal, m.style)
    }

    @Test fun aRoundTwoEntryIsOneChipWithARound() {
        val steps = listOf(step("lint", "done"), step("suites", "failed"), step("lint", "done", 2), step("suites", "current", 2))
        val m = assertNotNull(LandingSteps.model(batch(steps), t0))
        assertEquals(listOf("lint", "suites"), m.chips.map { it.id })
        assertEquals(listOf("round 2", "round 2"), m.chips.map { it.round })
        assertEquals(StepChipState.Current, m.chips[1].state)
    }

    @Test fun currentStepGivesProgressTimeWaitingAndDetail() {
        val cur = BatchCurrentStep(
            id = "suites", name = "suites", index = 4, total = 9, entered_ms = t0, typical_ms = 360_000,
            waiting = "a node", detail = "cargo-workspace on GitHub", progress = BatchProgress(done = 2, total = 5, unit = "suite"),
        )
        val m = assertNotNull(LandingSteps.model(batch(plain, cur), t0 + 14 * 60_000))
        assertEquals("step 4 of 9", m.narrowText)
        assertEquals("suite 2 of 5", m.progressText)
        assertEquals(0.4, m.progressFraction)
        assertEquals("In suites for 14 min (usually ~6 min)", m.timeText)
        assertEquals(listOf("waiting: a node", "In suites for 14 min (usually ~6 min)", "cargo-workspace on GitHub"), m.lines.map { it.text })
    }

    @Test fun approximateCountsHaveATilde() {
        val cur = BatchCurrentStep(id = "suites", name = "suites", progress = BatchProgress(done = 3, total = 5, unit = "split run", approximate = true))
        assertEquals("split run 3 of ~5", LandingSteps.model(batch(plain, cur), t0)?.progressText)
    }

    @Test fun aStuckStepIsFlaggedAndItsReasonComesFirst() {
        val cur = BatchCurrentStep(id = "lint", name = "lint", entered_ms = t0, waiting = "a node")
        val m = assertNotNull(LandingSteps.model(batch(plain, cur, "stuck", "lint made no progress for 31 min", "lint"), t0 + 60_000))
        assertEquals(listOf("lint"), m.chips.filter { it.stuck }.map { it.id })
        assertEquals(StepStyle.Stuck, m.style)
        assertEquals(StepStripLine("lint made no progress for 31 min", StepStyle.Stuck), m.lines.first())
        // Without a named step the current one is the stuck one.
        assertEquals(listOf("lint"), LandingSteps.model(batch(plain, cur, "stuck", "why"), t0)!!.chips.filter { it.stuck }.map { it.id })
        assertEquals(StepStyle.Warn, LandingSteps.model(batch(plain, cur, "warn", "slow"), t0)!!.style)
    }

    @Test fun narrowFallbackWithoutCurrentStepCountsChips() {
        val m = assertNotNull(LandingSteps.model(batch(plain), t0))
        assertEquals("step 3 of 5", m.narrowText)
        assertNull(m.progressText)
        assertNull(m.timeText)
    }

    @Test fun anOldDaemonWithNoStepsHasNoModelAndTheOldTimingText() {
        val old = BatchLine(id = 1, running = true, phase = "running suites", phase_ms = 17 * 60_000L, typical_ms = 6 * 60_000L)
        assertNull(LandingSteps.model(old, t0))
        assertEquals("17 min (usually ~6 min)", LandingSteps.timingLine(old, t0))
    }

    @Test fun timingLineIsThePerStepOneWithSteps() {
        val cur = BatchCurrentStep(id = "lint", name = "lint", entered_ms = t0)
        assertEquals("In lint for 2 min", LandingSteps.timingLine(batch(plain, cur), t0 + 120_000))
    }

    @Test fun nothingReportedFromLastProgress() {
        assertEquals("Nothing reported for 12 min", LandingSteps.nothingReported(BatchLine(last_progress_ms = 12 * 60_000L)))
        assertNull(LandingSteps.nothingReported(BatchLine()))
    }

    @Test fun taskExtrasNameTheStepUnlessItRepeatsQueued() {
        assertEquals("lint · verifying", LandingSteps.taskExtras(TaskLanding(status = "in_batch", step_name = "lint", standing = "verifying")))
        assertEquals("queued #2, behind 1 batch", LandingSteps.taskExtras(TaskLanding(status = "queued", position = 2, why = "behind 1 batch", step_name = "queued")))
        assertEquals("waiting_ahead · queued #1", LandingSteps.taskExtras(TaskLanding(status = "queued", position = 1, step_name = "waiting_ahead")))
        assertEquals("verifying", LandingSteps.taskExtras(TaskLanding(status = "in_batch", standing = "verifying")))
    }

    @Test fun everyLiveBatchOfAProjectIsListedOldestFirst() {
        val c = ProjectLanding(project = "web", batches = listOf(
            BatchLine(id = 9, running = true, phase = "verifying"), BatchLine(id = 4, phase = "landed"), BatchLine(id = 5, running = true, phase = "verifying"),
        ))
        assertEquals(listOf(5L, 9L), LandingCards.liveBatches(c).map { it.id })
        assertTrue(LandingCards.liveBatches(ProjectLanding(project = "x")).isEmpty())
    }
}
