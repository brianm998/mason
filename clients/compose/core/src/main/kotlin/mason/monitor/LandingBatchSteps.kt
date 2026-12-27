// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.BatchStep
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter

/** One row of the batch page's "Steps" section (#2988); the same text as the Swift monitor. */
data class LandingBatchStepRow(
    /** The step's name, e.g. "suites" or "fixing (fix-forward)". */
    val label: String,
    /** "round 2", only when the batch ran more than one round. */
    val round: String?,
    /** Local start time, "14:03:07". */
    val start: String,
    /** "9 min", or "running for 42 s" on the open step. */
    val duration: String,
    /** "passed", "red", "landed", "parked", "running", ... */
    val outcome: String,
    /** "good", "bad", "warn" or "neutral". */
    val tone: String,
    val open: Boolean,
)

object LandingBatchSteps {
    private val CHECKS = setOf("lint", "build", "suites", "fast", "ci")

    /** The steps the batch went through, earliest first; skipped and not-yet-entered steps are left out. */
    fun rows(steps: List<BatchStep>, nowMs: Long, zone: ZoneId = ZoneId.systemDefault()): List<LandingBatchStepRow> {
        val sorted = steps.filter { it.state != "skipped" && it.entered_ms > 0 }.sortedBy { it.entered_ms }
        val multiRound = (sorted.maxOfOrNull { it.round } ?: 0) > 1
        val fmt = DateTimeFormatter.ofPattern("HH:mm:ss").withZone(zone)
        return sorted.map { s ->
            val open = s.state == "current"
            val duration = if (open) "running for ${Format.duration(maxOf(0L, nowMs - s.entered_ms))}"
            else Format.duration(maxOf(0L, s.left_ms - s.entered_ms))
            val (outcome, tone) = outcomeText(s)
            LandingBatchStepRow(
                label = s.name.ifEmpty { s.id },
                round = if (multiRound && s.round > 0) "round ${s.round}" else null,
                start = fmt.format(Instant.ofEpochMilli(s.entered_ms)),
                duration = duration, outcome = outcome, tone = tone, open = open,
            )
        }
    }

    internal fun outcomeText(s: BatchStep): Pair<String, String> {
        if (s.state == "current") return "running" to "neutral"
        if (s.outcome == "warned" || s.outcome == "warn") return "passed with warnings" to "warn"
        if (s.outcome.isNotEmpty()) return s.outcome to when (s.outcome) {
            "landed" -> "good"
            "parked", "failed", "abandoned", "interrupted" -> "bad"
            else -> "neutral"
        }
        if (s.state == "failed") return (if (s.id in CHECKS) "red" else "failed") to "bad"
        return (if (s.id in CHECKS) "passed" else "done") to "good"
    }
}
