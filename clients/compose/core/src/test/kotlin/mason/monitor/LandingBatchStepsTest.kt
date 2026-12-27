// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.BatchStep
import java.time.ZoneId
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue

/** #2988: the batch page's step rows, the same cases as the Swift tests. Times come from fixtures. */
class LandingBatchStepsTest {
    private val utc = ZoneId.of("UTC")
    private val t0 = 1_797_415_200_000L // 2026-12-16 10:00:00 UTC

    private fun step(id: String, name: String, at: Long, took: Long, state: String = "done", round: Int = 1, outcome: String = "") =
        BatchStep(id = id, name = name, state = state, entered_ms = t0 + at,
            left_ms = if (state == "current") 0 else t0 + at + took, round = round, outcome = outcome)

    @Test fun stepsAreEarliestFirstWithStartAndDuration() {
        val steps = listOf(
            step("suites", "suites", 120_000, 540_000),
            step("forming", "forming", 0, 30_000),
            step("merging", "merging", 30_000, 90_000),
        )
        val rows = LandingBatchSteps.rows(steps, t0 + 900_000, utc)
        assertEquals(listOf("forming", "merging", "suites"), rows.map { it.label })
        assertEquals(listOf("10:00:00", "10:00:30", "10:02:00"), rows.map { it.start })
        assertEquals(listOf("30 s", "1 min", "9 min"), rows.map { it.duration })
        assertEquals(listOf("done", "done", "passed"), rows.map { it.outcome })
    }

    @Test fun openStepShowsRunningFor() {
        val steps = listOf(
            step("suites", "suites", 0, 60_000, state = "failed"),
            step("fixing", "fixing (fix-forward)", 60_000, 0, state = "current"),
        )
        val rows = LandingBatchSteps.rows(steps, t0 + 160_000, utc)
        assertEquals("red", rows[0].outcome)
        assertEquals("bad", rows[0].tone)
        assertEquals("running for 1 min", rows[1].duration)
        assertEquals("running", rows[1].outcome)
        assertTrue(rows[1].open)
        assertFalse(rows[0].open)
    }

    @Test fun aWarnedStepIsYellowWithWords() {
        val rows = LandingBatchSteps.rows(listOf(step("suites", "suites", 0, 5, outcome = "warned")), t0 + 10, utc)
        assertEquals(listOf("passed with warnings" to "warn"), rows.map { it.outcome to it.tone })
    }

    @Test fun roundsAreLabelledOnlyWhenMoreThanOne() {
        val one = listOf(step("forming", "forming", 0, 1000), step("merging", "merging", 1000, 1000))
        assertEquals(listOf(null, null), LandingBatchSteps.rows(one, t0, utc).map { it.round })
        val two = one + step("merging", "merging", 5000, 1000, round = 2)
        assertEquals(listOf("round 1", "round 1", "round 2"), LandingBatchSteps.rows(two, t0, utc).map { it.round })
        assertNull(LandingBatchSteps.rows(emptyList(), t0, utc).firstOrNull())
    }
}
