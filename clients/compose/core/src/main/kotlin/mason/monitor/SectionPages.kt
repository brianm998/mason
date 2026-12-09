// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.*

/**
 * What the section detail pages ([Page.Section]) read. They draw the same view-model rows as
 * the sidebar (project-scoped, in the daemon's order: not waiting first, then age).
 */
object SectionPages {
    fun title(name: String): String = when (name) {
        "active_models" -> "Active models"
        "landing" -> "Landing queue"
        "queued" -> "Queued"
        "cpu" -> "CPU"
        "disk" -> "Disk"
        "github" -> "GitHub"
        "compilation" -> "Compilation"
        "exploring" -> "Exploring"
        "developing" -> "Developing"
        "testing" -> "Testing"
        "review" -> "Review"
        "needs_attention" -> "Needs you"
        "proposed" -> "Proposed"
        "failed" -> "Failed"
        "intake" -> "Intake"
        else -> LandingPages.title(name)
    }

    /** "12 of 40 suites" for a task whose running step counts, else "". */
    fun suiteProgress(row: TaskRow): String {
        val c = row.progress.running ?: return ""
        if (!c.hasRealTotal) return ""
        return "${c.done} of ${c.total} ${c.unit.ifEmpty { "suites" }}"
    }
}

/** The task rows of a stage's page, in the sidebar's order. */
fun MonitorModel.sectionRows(name: String): List<TaskRow> =
    sidebar?.sections?.firstOrNull { it.state == name }?.rows.orEmpty()

/** The rows Skip testing applies to: those whose actions include it. */
fun MonitorModel.skippableRows(rows: List<TaskRow>): List<TaskRow> = rows.filter { "skip_test" in it.allowed_actions }

/** Skip testing for every row that allows it: the sidebar's command, once per task. */
fun MonitorModel.skipAllTests(rows: List<TaskRow>) {
    skipDisabledReason?.let { skipNotice = it; return }
    val targets = skippableRows(rows)
    if (targets.isEmpty()) {
        skipNotice = "Nothing to skip: no task here allows it"
        return
    }
    // An empty step is sent as it is: the daemon reads it as the task's test step.
    skipBatch = targets.map { it.id }
    skipBatchOpen = true
    skipNotice = null
    targets.forEach { skipTest(it.id, it.step) }
    finishSkipBatch()
}

/** True while any of these rows has a skip pending: Skip testing for all is disabled then. */
fun MonitorModel.anySkipPending(rows: List<TaskRow>): Boolean = rows.any { pendingCommand(it.id, "skip_test") != null }

/** What Skip testing for all says instead of its name while skips are pending; null otherwise. */
fun MonitorModel.skipAllLabel(rows: List<TaskRow>): String? {
    if (!anySkipPending(rows)) return null
    val total = if (skipBatch.isEmpty()) rows.count { pendingCommand(it.id, "skip_test") != null } else skipBatch.size
    val answered = skipBatch.count { t ->
        val p = pendingCommand(t, "skip_test")
        (p == null || p.stage == PendingStage.ACCEPTED) && actionErrors[t] == null
    }
    if (skipBatch.isEmpty() || answered == 0) return "Skipping testing for $total task${if (total == 1) "" else "s"}…"
    return "Skipped $answered of $total, waiting for the pipeline…"
}

/** Once masond has answered every skip of the batch, says what happened: all accepted, or which were refused. */
internal fun MonitorModel.finishSkipBatch() {
    if (!skipBatchOpen || skipBatch.isEmpty()) return
    if (skipBatch.any { pendingCommand(it, "skip_test")?.stage == PendingStage.SENDING }) return
    val refused = skipBatch.filter { actionErrors[it] != null }
    val n = skipBatch.size
    skipNotice = if (refused.isEmpty()) "Skipped testing for $n task${if (n == 1) "" else "s"}"
    else "Skipped testing for ${n - refused.size} of $n; refused: ${refused.joinToString(", ") { "#$it" }}"
    skipBatchOpen = false
}

/** Why Skip testing cannot be used, or null when it can; the button is disabled with this beside it. */
val MonitorModel.skipDisabledReason: String?
    get() = readOnlyReason?.let { "Read-only: $it" } ?: if (!isOwner) "Only the owner can skip testing" else null

/** The count for a capped section page's header ("500 of 2000"), else null. */
fun MonitorModel.sectionCountText(name: String): String? {
    val s = sidebar?.sections?.firstOrNull { it.state == name } ?: return null
    return if (isCapped(s)) countText(s) else null
}
