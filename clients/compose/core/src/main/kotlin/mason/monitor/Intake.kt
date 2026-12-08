// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.IntakeRefine
import mason.v1.IntakeSplitPart

/**
 * The Intake page (#1753, the same as the Swift monitor's #1752): every issue that reaches the owner
 * from a tracker, in one list, grouped by what it needs next. Built from the header's candidates and
 * not-imported list and the sidebar's imported proposals with their refine state, so it follows the
 * project filter the daemon already applied.
 */
enum class IntakeGroup(val key: String, val title: String) {
    New("new", "New"),
    Proposed("proposed", "Proposed"),
    Refining("refining", "Refining"),
    NeedsYou("needsYou", "Needs you"),
    Waiting("waiting", "Waiting on reporter"),
    Ready("ready", "Ready"),
    Split("split", "Split proposed"),
    Blocked("blocked", "Blocked"),
}

/** One line of the Intake page. */
data class IntakeEntry(
    val group: IntakeGroup,
    val project: String,
    val number: Long,
    val title: String,
    /** The imported task, 0 for a candidate or a not-imported issue (nothing to approve yet). */
    val task: Long,
    /** The brief's one line once refined; for a candidate or a blocked issue, why it is listed. */
    val summary: String,
    val author: String = "",
    val outsider: Boolean = false,
    val createdMs: Long = 0,
    val labels: List<String> = emptyList(),
    val url: String = "",
    val brief: IntakeRefine? = null,
    /** The issue's text as imported; untrusted, shown as plain text. */
    val body: String = "",
) {
    val id: String get() = "intake:$project:$number"
}

/** One part of a split in the editor. */
data class IntakePartEdit(
    val title: String,
    val body: String,
    val priority: String,
    val exitTest: String,
    val after: List<Int>,
    val drop: Boolean = false,
) {
    constructor(p: IntakeSplitPart) : this(p.title, p.body, p.priority, p.exit_test, p.after)
}

object Intake {
    /** The group a proposed import belongs to, from its refine state. */
    fun group(r: IntakeRefine): IntakeGroup {
        if (r.marker == "refining") return IntakeGroup.Refining
        return when (r.verdict) {
            "needs_owner" -> IntakeGroup.NeedsYou
            "split" -> IntakeGroup.Split
            "ready" -> IntakeGroup.Ready
            else -> IntakeGroup.Proposed
        }
    }

    /** What Ask reporter starts from: the brief's questions for the reporter, one per line. */
    fun askReporterText(b: IntakeRefine): String = b.questions_for_reporter.joinToString("\n") { "- $it" }

    /** The buttons the detail shows for an entry, by verdict (names are what the views draw). */
    fun buttons(e: IntakeEntry, splitSupported: Boolean): List<String> = when (e.group) {
        IntakeGroup.New -> listOf("Enqueue", "Propose", "Dismiss", "Open issue")
        IntakeGroup.NeedsYou -> listOf("Answer", "Ask reporter", "Approve anyway", "Dismiss")
        IntakeGroup.Ready -> listOf("Approve", "Approve and explore", "Ask reporter", "Reject")
        IntakeGroup.Split -> (if (splitSupported) listOf("Approve split") else emptyList()) + listOf("Approve as one", "Reject")
        IntakeGroup.Proposed, IntakeGroup.Waiting -> listOf("Enqueue", "Refine", "Add note", "Dismiss", "Open issue")
        IntakeGroup.Refining -> listOf("Add note", "Open issue")
        IntakeGroup.Blocked -> listOf("Open issue")
    }
}

/** Every entry, in group order, and within a group by project then issue number. */
fun MonitorModel.intakeEntries(): List<IntakeEntry> {
    val out = mutableListOf<IntakeEntry>()
    header?.candidates.orEmpty().forEach { c ->
        out += IntakeEntry(IntakeGroup.New, c.project, c.number, c.title, 0, c.reason, c.author, c.outsider,
            c.created_ms, c.labels, c.url)
    }
    sidebar?.sections?.firstOrNull { it.state == "proposed_imports" }?.rows.orEmpty().filter { it.issue != 0L }.forEach { r ->
        val brief = r.refine
        out += IntakeEntry(brief?.let(Intake::group) ?: IntakeGroup.Proposed, r.project, r.issue, r.title, r.id,
            brief?.summary.orEmpty(), createdMs = r.enqueued_ms, url = r.issue_url, brief = brief, body = r.body)
    }
    header?.pending_issues.orEmpty().forEach { p ->
        out += IntakeEntry(IntakeGroup.Blocked, p.project, p.number, p.title, 0, p.reason, url = p.url)
    }
    val order = IntakeGroup.entries
    // sortedWith is stable, so equal keys keep the order they were listed in.
    return out.sortedWith(compareBy({ order.indexOf(it.group) }, { it.project }, { it.number }))
}

/** The groups that have entries, in order. Waiting on reporter stays hidden until the daemon sends that state. */
fun MonitorModel.intakeGroups(): List<Pair<IntakeGroup, List<IntakeEntry>>> {
    val all = intakeEntries()
    return IntakeGroup.entries.mapNotNull { g -> all.filter { it.group == g }.takeIf { it.isNotEmpty() }?.let { g to it } }
}

/** The Intake tile's count: everything waiting on the owner or about to be (all but Refining). */
val MonitorModel.intakeCount: Int get() = intakeEntries().count { it.group != IntakeGroup.Refining }

/** Issues that need the owner to answer (`needs_owner`). */
val MonitorModel.intakeNeedsYouCount: Int get() = intakeEntries().count { it.group == IntakeGroup.NeedsYou }

// ---- actions (owner only; each is one request the daemon checks again) ----

private fun MonitorModel.intakePost(path: String, body: Map<String, Any?>) =
    raw("POST", path, json = EditorJson.text(body))

/** Take a candidate: `queued` enqueues it, otherwise it is proposed. */
fun MonitorModel.intakeTake(project: String, number: Long, queued: Boolean) =
    intakePost("/intake/$project/$number/take", mapOf("as" to if (queued) "queued" else "proposed"))

fun MonitorModel.intakeDismiss(project: String, number: Long, reason: String) =
    intakePost("/intake/$project/$number/dismiss", mapOf("reason" to reason))

/** Run refine again, with an owner note when there is one. */
fun MonitorModel.intakeRefine(task: Long, note: String = "") {
    val n = note.trim()
    intakePost("/tasks/$task/refine", if (n.isEmpty()) emptyMap() else mapOf("note" to n))
}

/** An owner note on the task. [post] also writes it to the issue: the caller confirms first. */
fun MonitorModel.intakeNote(task: Long, text: String, post: Boolean) {
    val t = text.trim()
    if (t.isEmpty()) return
    intakePost("/tasks/$task/notes", mapOf("text" to t, "post" to post))
}

/** Approve: a ready brief skips explore; [explore] keeps it. */
fun MonitorModel.intakeApprove(task: Long, explore: Boolean) =
    intakePost("/tasks/$task/approve", if (explore) mapOf("explore" to true) else emptyMap())

/** Approve the split the brief proposes (the daemon refuses it before it supports it). */
fun MonitorModel.intakeApproveSplit(task: Long) = intakePost("/tasks/$task/approve", mapOf("split" to true))

/** Keep edited parts; a part with `drop` set goes. Order is the list's order. */
fun MonitorModel.intakeSaveSplit(task: Long, parts: List<IntakePartEdit>) {
    val ps = parts.map {
        val p = mutableMapOf<String, Any?>("title" to it.title, "body" to it.body, "priority" to it.priority,
            "exit_test" to it.exitTest, "after" to it.after)
        if (it.drop) p["drop"] = true
        p
    }
    intakePost("/tasks/$task/split", mapOf("parts" to ps))
}
