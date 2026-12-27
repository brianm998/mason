// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.BatchSuiteRun
import mason.v1.BatchSuiteSegment
import mason.v1.RedTest
import mason.v1.RedTestSplit
import mason.v1.RedTestSuspect
import kotlin.test.Test
import kotlin.test.assertEquals

class LandingExplainTest {
    @Test fun chipsFollowRerunAndBase() {
        assertEquals(listOf(LandingExplain.Chip("real", "bad"), LandingExplain.Chip("red at base: excused", "good")),
            LandingExplain.chips(RedTest(rerun = "reproduced", base = "red")))
        assertEquals(listOf(LandingExplain.Chip("flaky", "neutral"), LandingExplain.Chip("green at base", "neutral")),
            LandingExplain.chips(RedTest(rerun = "passed", base = "green")))
        assertEquals(emptyList(), LandingExplain.chips(RedTest(rerun = "not_rerun", base = "not_run")))
    }

    @Test fun suspectsOutcomeAndTitle() {
        val t = RedTest(suite = "cargo", name = "a::b", suspects = listOf(RedTestSuspect(task = 12, reason = "same file"), RedTestSuspect(task = 3)),
            outcome = "parked", parked_tasks = listOf(2729L), reproduced_by = listOf(RedTestSplit(split = 2, reproduced = true), RedTestSplit(split = 0)))
        assertEquals("#12 (same file), #3", LandingExplain.suspects(t))
        assertEquals("parked #2729", LandingExplain.outcome(t))
        assertEquals("cargo: a::b", LandingExplain.title(t))
        assertEquals(listOf("split run 3"), LandingExplain.reproducers(t))
    }

    @Test fun aWarnedTestIsYellowAndSaysSo() {
        val t = RedTest(rerun = "reproduced", base = "red_different", outcome = "warned")
        assertEquals(listOf("warn", "warn"), LandingExplain.chips(t).map { it.tone })
        assertEquals("warning only", LandingExplain.outcome(t))
        val r = mason.v1.BatchSuiteRun(suite = "cargo", result = "warned")
        assertEquals("cargo (warning)", LandingExplain.suiteHead(r))
    }

    @Test fun orderedPutsRealFirst() {
        val ts = listOf(RedTest(name = "c"), RedTest(name = "b", rerun = "passed"), RedTest(name = "a", rerun = "reproduced"))
        assertEquals(listOf("a", "b", "c"), LandingExplain.ordered(ts).map { it.name })
    }

    @Test fun suiteWordsAndBar() {
        val r = BatchSuiteRun(suite = "cargo", round = "2", result = "red", scope = " whole: x ",
            segments = listOf(BatchSuiteSegment(phase = "waiting for a runner", duration_ms = 240_000), BatchSuiteSegment(phase = "running", duration_ms = 720_000)))
        assertEquals("cargo (round 2, red)", LandingExplain.suiteHead(r))
        assertEquals("whole: x", LandingExplain.scope(r))
        assertEquals(0.25 to 0.75, LandingExplain.barShares(r))
        assertEquals("waited 4 min, ran 12 min", LandingExplain.barText(r))
        assertEquals(0.0 to 0.0, LandingExplain.barShares(BatchSuiteRun()))
        assertEquals("", LandingExplain.barText(BatchSuiteRun()))
    }
}
