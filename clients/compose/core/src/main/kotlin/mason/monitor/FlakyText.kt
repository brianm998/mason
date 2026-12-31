// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.FlakyTest
import mason.v1.FlakyTests

/** One flaky test in words, for the list behind the flaky line (decision 4575). */
data class FlakyRow(
    val test: String,
    val suite: String,
    /** "flaked in 3 tasks in 7 days". */
    val flaked: String,
    /** "last seen 2 h ago"; empty when not known. */
    val lastSeen: String,
    /** The open fix task; 0: none. */
    val fixTask: Long,
    /** That task's state, or "no fix task". */
    val fixText: String,
    val cause: String,
    /** "Quarantined by a person"; empty otherwise. */
    val quarantined: String,
)

/** The flaky line, marked as a warning, and the list it opens. */
data class FlakyList(val line: String, val rows: List<FlakyRow>)

object FlakyText {
    /** The text form of the warning sign, so that the line is never told by colour alone. */
    const val SIGN = "\u26A0\uFE0E"
    const val MAIN_GREEN = "Main tests green"

    /** Null from an older daemon or with no flaky tests: nothing is drawn. */
    fun of(f: FlakyTests?, nowMs: Long): FlakyList? =
        if (f == null || f.line.isEmpty()) null else FlakyList("$SIGN ${f.line}", f.tests.map { row(it, nowMs) })

    fun cause(c: String): String = when (c) {
        "race" -> "Race in the code"
        "test" -> "The test itself"
        "outside" -> "Outside the code"
        else -> "Cause not known yet"
    }

    fun row(t: FlakyTest, nowMs: Long) = FlakyRow(
        test = t.test,
        suite = t.suite,
        flaked = "flaked in ${t.flakes} task${if (t.flakes == 1) "" else "s"} in 7 days",
        lastSeen = if (t.last_seen_ms == 0L) "" else "last seen " + CiCardContent.ago((nowMs - t.last_seen_ms) / 1000),
        fixTask = t.fix_task,
        fixText = if (t.fix_task == 0L) "no fix task" else t.fix_state.replace('_', ' '),
        cause = cause(t.cause),
        quarantined = if (t.by_person) "Quarantined by a person" else "",
    )
}
