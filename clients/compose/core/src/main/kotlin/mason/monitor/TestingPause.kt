// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.ImportantTask
import mason.v1.ProjectLanding
import mason.v1.TestingPauseOption
import mason.v1.TestingPauseOptionsView
import mason.v1.TestingPauseState
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.Locale

/**
 * The testing pause dialog (#2816, as the Swift monitor's #2815): what the owner chose so far, and what the daemon
 * says each choice covers (`TESTING_PAUSE_OPTIONS`). The view only draws what this decides.
 */
data class TestingPauseDialog(
    val project: String,
    /** "landing" or "all". */
    val scope: String = "landing",
    /** "waiting", "waiting_and_testing" or "until_empty". */
    val setKind: String = "waiting",
    val batchSize: Int = DEFAULT_BATCH,
    val hours: Int = DEFAULT_HOURS,
    /** The daemon's answer for this project; null until it arrives. */
    val options: TestingPauseOptionsView? = null,
) {
    val title: String get() = "Pause testing for $project while its queue lands?"

    val cost: String get() = "Changes land with only lint and build checks until a full test runs."

    fun scopeNote(key: String): String =
        if (key == "all") "Tasks skip their own tests as well as landing's." else "Tasks still run their own tests; only landing is cut to lint and build."

    /** The hours the daemon allows, at most; every choice stays when the daemon names no limit. */
    val hourChoices: List<Int>
        get() {
            val max = options?.max_hours ?: 0
            return if (max <= 0) HOUR_CHOICES else HOUR_CHOICES.filter { it <= max }
        }

    fun option(kind: String): TestingPauseOption? = options?.options?.firstOrNull { it.set_kind == kind }

    fun count(kind: String): Int = option(kind)?.task_count ?: 0

    fun important(kind: String): List<ImportantTask> = option(kind)?.important.orEmpty()

    /** "31 tasks, 2 important", or "loading…" before the daemon has answered. */
    fun summary(kind: String): String {
        if (option(kind) == null) return "loading…"
        val n = count(kind)
        val i = important(kind).size
        return "$n task${if (n == 1) "" else "s"}" + if (i > 0) ", $i important" else ""
    }

    /** "#12 Title (urgent)" for each important task of a set. */
    fun importantLines(kind: String): List<String> = important(kind).map { "${it.key} ${it.title} (${it.why})" }

    /** A typical batch time for what the pause would do, or null when none was measured. */
    val estimate: String?
        get() {
            val o = options ?: return null
            if (o.fast_track_measured <= 0 || o.fast_track_batch_ms <= 0) return null
            return "Fast-track batches lately took about ${Format.duration(o.fast_track_batch_ms)}" +
                if (o.median_batch_ms > 0) " (normal batches: ${Format.duration(o.median_batch_ms)})" else ""
        }

    /** Why Confirm is off, or null when it can be pressed: a pause on nothing does nothing. */
    val blocker: String?
        get() = when {
            options == null -> "Loading what the pause would cover…"
            options.active -> "A testing pause is already on"
            count(setKind) == 0 -> "Nothing is in that set"
            else -> null
        }

    /** The body of `POST /projects/{name}/testing-pause`. */
    val requestJson: String
        get() = """{"batch_size":$batchSize,"hours":$hours,"reason":"started from the monitor","scope":"$scope","set":"$setKind"}"""

    companion object {
        const val DEFAULT_BATCH = 32
        const val DEFAULT_HOURS = 24
        val BATCH_CHOICES = listOf(8, 16, 32, 64, 128)
        val HOUR_CHOICES = listOf(1, 2, 4, 8, 12, 24)
        val SCOPES = listOf("landing" to "Landing only", "all" to "All testing")
        val SETS = listOf(
            "waiting" to "Everything waiting to land now",
            "waiting_and_testing" to "Waiting and in testing",
            "until_empty" to "Until the queue is empty",
        )
        /** The last option is not a choice: a full test always follows, so it is shown as required. */
        const val FULL_TEST_LABEL = "Run a full test afterwards and file tickets for its reds"
        const val END_CONFIRM = "End the testing pause? Tasks not yet landed are tested normally again, and the full test starts."
    }
}

/** The words of the banner while a pause is on. */
object TestingPauseText {
    /** The yellow label on a paused project's landing card. */
    const val PAUSED_LABEL = "Testing paused"
    /** The card's button while a pause is on. */
    const val RESUME_BUTTON = "Resume testing"

    /** "Testing paused: 31 of 84 landed, lint and build only, since 09:00, ends by 09:00 tomorrow". */
    fun banner(s: TestingPauseState, nowMs: Long, zone: ZoneId = ZoneId.systemDefault()): String {
        val what = if (s.scope == "all") "no tests" else "lint and build only"
        return "Testing paused: ${s.landed} of ${s.set_size} landed, $what, since ${whenText(s.started_at, nowMs, zone)}, ends by ${whenText(s.expires_at, nowMs, zone)}"
    }

    /** "09:00", "09:00 tomorrow" or "09:00 yesterday"; a farther day names its date. */
    fun whenText(tMs: Long, nowMs: Long, zone: ZoneId): String {
        val t = Instant.ofEpochMilli(tMs).atZone(zone)
        val clock = t.format(DateTimeFormatter.ofPattern("HH:mm", Locale.ROOT))
        val days = java.time.temporal.ChronoUnit.DAYS.between(Instant.ofEpochMilli(nowMs).atZone(zone).toLocalDate(), t.toLocalDate())
        return when (days) {
            0L -> clock
            1L -> "$clock tomorrow"
            -1L -> "$clock yesterday"
            else -> t.format(DateTimeFormatter.ofPattern("d MMM HH:mm", Locale.ENGLISH))
        }
    }
}

/** A project's card on the landing view. */
fun MonitorModel.landingCard(project: String): ProjectLanding? = landing?.cards?.firstOrNull { it.project == project }

/** The pause shown on a card while it is on; null otherwise. */
fun activeTestingPause(c: ProjectLanding): TestingPauseState? = c.testing_pause?.takeIf { it.active }

/** One banner per paused project, for Home and the Landing page. */
data class TestingPauseBanner(val project: String, val text: String, val canEnd: Boolean)

fun MonitorModel.testingPauseBanners(nowMs: Long = System.currentTimeMillis(), zone: ZoneId = ZoneId.systemDefault()): List<TestingPauseBanner> =
    landing?.cards.orEmpty().mapNotNull { c ->
        activeTestingPause(c)?.let { TestingPauseBanner(c.project, TestingPauseText.banner(it, nowMs, zone), canAct) }
    }

/**
 * Owner devices only. On a card the button shows where the daemon offers it; [always] is the Landing page's card,
 * which owners can reach whenever no pause is on.
 */
fun MonitorModel.canTestingPause(c: ProjectLanding, always: Boolean = false): Boolean =
    canAct && activeTestingPause(c) == null && (always || c.offer_testing_pause)

fun MonitorModel.askTestingPause(project: String) {
    testingPauseAsk = TestingPauseDialog(project)
    subscribe?.invoke()
}

fun MonitorModel.cancelTestingPause() {
    testingPauseAsk = null
    subscribe?.invoke()
}

/** The daemon's answer for the dialog now open. */
fun MonitorModel.noteTestingPauseOptions(v: TestingPauseOptionsView) {
    val a = testingPauseAsk ?: return
    if (a.project != v.project) return
    testingPauseAsk = a.copy(options = v)
}

/** Confirm: start the pause. Owner only; the daemon enforces it too. */
fun MonitorModel.confirmTestingPause() {
    val a = testingPauseAsk ?: return
    if (!canAct || a.blocker != null) return
    cancelTestingPause()
    raw("POST", "/projects/${a.project}/testing-pause", id = "testing-pause:${a.project}", json = a.requestJson)
}

/** Resume testing: open its own confirmation dialog (not the Express one). */
fun MonitorModel.askResumeTesting(project: String) {
    val s = landingCard(project)?.let { activeTestingPause(it) } ?: return
    resumeTestingAsk = ResumeTestingDialog(project, s.landed.toLong(), s.set_size.toLong(), s.scope)
}

fun MonitorModel.cancelResumeTesting() { resumeTestingAsk = null }

/** Confirm: end the pause (one DELETE) and close the dialog. */
fun MonitorModel.confirmResumeTesting() {
    val a = resumeTestingAsk ?: return
    resumeTestingAsk = null
    askEndTestingPause(a.project)
    confirmEndTestingPause()
}

fun MonitorModel.askEndTestingPause(project: String) { endTestingPauseAsk = project }

fun MonitorModel.cancelEndTestingPause() { endTestingPauseAsk = null }

fun MonitorModel.confirmEndTestingPause() {
    val p = endTestingPauseAsk ?: return
    endTestingPauseAsk = null
    if (!canAct) return
    raw("DELETE", "/projects/$p/testing-pause", id = "testing-pause-end:$p", json = "{}")
}

/** The confirmation dialog of Resume testing: what the pause did so far and what ending it does. */
data class ResumeTestingDialog(val project: String, val landed: Long, val setSize: Long, val scope: String) {
    val title: String get() = "Resume testing: $project"

    /** "31 of 84 tasks landed without their tests" (lint and build only when the scope is landing). */
    val progress: String
        get() = "$landed of $setSize tasks landed " + if (scope == "all") "without their tests" else "with lint and build only"

    /** What resuming does, one sentence each. */
    val consequences: List<String> = listOf(
        "Tasks that have not landed are tested normally again.",
        "Tasks that already landed keep their owed test debts.",
        "A full test of the project starts now; if it is red, the failures are filed as tickets.",
        "Until that test is green, the landed tasks count as untested.",
    )

    companion object {
        const val CONFIRM = "Resume testing"
        const val CANCEL = "Keep paused"
    }
}
