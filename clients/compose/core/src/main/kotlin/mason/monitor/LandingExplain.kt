// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.BatchSuiteRun
import mason.v1.BatchSuiteSegment
import mason.v1.RedTest

/**
 * Why a landing batch is red and how its suites ran (a port of the Swift `LandingExplain`): the words for the
 * batch page's "Red tests" section and per-suite scope, placement and wait/run bar. Pure. An older daemon sends no
 * `red_tests` or `suite_runs`; then nothing is shown.
 */
object LandingExplain {
    /** One verdict chip; [tone] is "bad", "warn", "good" or "neutral". */
    data class Chip(val text: String, val tone: String)

    fun isWarning(t: RedTest): Boolean = t.outcome == "warned"

    /** Its failures were all in warning-only groups. */
    fun isWarning(r: BatchSuiteRun): Boolean = r.result == "warn" || r.result == "warned"

    fun chips(t: RedTest): List<Chip> = buildList {
        // A warning-only test stops no work: what would be red is warning yellow.
        val bad = if (isWarning(t)) "warn" else "bad"
        when (t.rerun) {
            "reproduced" -> add(Chip("real", bad))
            "passed" -> add(Chip("flaky", "neutral"))
        }
        // The daemon's words for the base (#3572); an older daemon sends none.
        if (t.base_verdict.isNotEmpty()) {
            val tone = when (t.base) {
                "red" -> "good"
                "red_different" -> bad
                else -> "neutral"
            }
            add(Chip(t.base_verdict, tone))
        } else {
            when (t.base) {
                "green" -> add(Chip("green at base", "neutral"))
                "red" -> add(Chip("red at base: excused", "good"))
                "red_different" -> add(Chip("red differently at base", bad))
            }
        }
    }

    /** "#12 (touches the same file)" for each suspect, joined. */
    fun suspects(t: RedTest): String =
        t.suspects.joinToString(", ") { if (it.reason.isEmpty()) "#${it.task}" else "#${it.task} (${it.reason})" }

    /** "parked #2729", "excused", "flaky", "unresolved", "warning only"; empty when the daemon gave none. */
    fun outcome(t: RedTest): String =
        if (isWarning(t)) "warning only" else if (t.outcome == "parked" && t.parked_tasks.isNotEmpty()) "parked " + t.parked_tasks.joinToString(" ") { "#$it" } else t.outcome

    /** The row's heading: "suite: name". */
    fun title(t: RedTest): String = if (t.suite.isEmpty()) t.name else "${t.suite}: ${t.name}"

    /** "split run 3" for each split run that reproduced it. */
    fun reproducers(t: RedTest): List<String> = t.reproduced_by.filter { it.reproduced }.map { "split run ${it.split + 1}" }

    /** Red tests worst first: real before flaky before the rest, then by suite and name. */
    fun ordered(ts: List<RedTest>): List<RedTest> {
        fun rank(t: RedTest) = if (t.rerun == "reproduced") 0 else if (t.rerun == "passed") 1 else 2
        return ts.sortedWith(compareBy({ rank(it) }, { it.suite }, { it.name }))
    }

    fun scope(r: BatchSuiteRun): String = r.scope.trim()

    fun placement(r: BatchSuiteRun): String = r.placed.trim()

    /** "cargo-workspace (round 2, red)". */
    fun suiteHead(r: BatchSuiteRun): String {
        val extra = listOf(if (r.round.isEmpty()) "" else "round ${r.round}", if (isWarning(r)) "warning" else r.result).filter { it.isNotEmpty() }.joinToString(", ")
        return if (extra.isEmpty()) r.suite else "${r.suite} ($extra)"
    }

    /** True for a segment that is time spent waiting (queued, for a runner, for a slot). */
    fun isWait(s: BatchSuiteSegment): Boolean {
        val p = s.phase.lowercase()
        return "wait" in p || "queue" in p || "pickup" in p
    }

    private fun waitMs(r: BatchSuiteRun) = r.segments.filter { isWait(it) }.sumOf { it.duration_ms }
    private fun runMs(r: BatchSuiteRun) = r.segments.filter { !isWait(it) }.sumOf { it.duration_ms }

    /** Wait and run shares of a suite's time, each 0..1 and adding to 1; both 0 with no time. */
    fun barShares(r: BatchSuiteRun): Pair<Double, Double> {
        val w = waitMs(r)
        val n = runMs(r)
        val total = (w + n).toDouble()
        return if (total <= 0.0) 0.0 to 0.0 else w / total to n / total
    }

    /** "waited 4 min, ran 31 min"; empty without segments. */
    fun barText(r: BatchSuiteRun): String =
        if (r.segments.isEmpty()) "" else "waited ${Format.duration(waitMs(r))}, ran ${Format.duration(runMs(r))}"
}
