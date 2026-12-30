// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.CommandResult
import mason.v1.DiagnosisView
import mason.v1.ProjectProblem
import mason.v1.ProjectsView
import java.net.URLEncoder

/*
 * The red lines of a project card and what the owner can do about each (task 3294, the Compose and
 * Android side of task 3293): a Fix button when nobody is on it, Diagnosing… while an agent works,
 * Make fixes once its proposal waits, and the fix task's number while a fix is under way. The rules
 * are here, with no window, so tests cover them; the desktop and phone cards only draw them. The
 * Swift monitor has the same rules (ProjectProblems.swift).
 */

/** What stands to the right of a problem line. */
sealed class ProblemControl {
    /** Nobody is on it: a Fix button. */
    data object Fix : ProblemControl()
    /** An agent works on it. [id] is 0 until the diagnosis is stored; [elapsed] is empty when the start is not known. */
    data class Diagnosing(val id: Long, val elapsed: String) : ProblemControl()
    /** The agent's proposal is ready: a Make fixes button. */
    data class MakeFixes(val id: Long) : ProblemControl()
    /** A fix is under way: its task, or (0) an automatic retry's line. */
    data class Fixing(val task: Long, val line: String) : ProblemControl()

    /** The words on the control. */
    val label: String
        get() = when (this) {
            Fix -> "Fix"
            is Diagnosing -> if (elapsed.isEmpty()) "Diagnosing…" else "Diagnosing… $elapsed"
            is MakeFixes -> "Make fixes"
            is Fixing -> if (task != 0L) "Fixing: #$task" else line.ifEmpty { "Fixing" }
        }

    /** Whether it is a button that starts something (Fix, Make fixes) and not a link. */
    val isButton: Boolean get() = this is Fix || this is MakeFixes
}

/** One red problem row of a project card. */
data class ProjectProblemRow(
    val key: String,
    val kind: String,
    val line: String,
    /** The `mason://` address the line opens. */
    val open: String,
    val control: ProblemControl,
) {
    /** Where a click on the control (a link, not a button) goes. */
    val controlAddress: String?
        get() = when (val c = control) {
            is ProblemControl.Diagnosing -> if (c.id != 0L) Page.Diagnosis(c.id.toString()).url else null
            is ProblemControl.Fixing -> if (c.task != 0L) Page.Task(c.task).url else null
            else -> null
        }

    companion object {
        fun of(p: ProjectProblem, nowMs: Long = System.currentTimeMillis()): ProjectProblemRow {
            val control = when (p.fix_state) {
                "diagnosing" -> ProblemControl.Diagnosing(
                    p.diagnosis_id,
                    if (p.started_ms > 0 && nowMs > p.started_ms) Format.duration(nowMs - p.started_ms) else "",
                )
                "ready" -> ProblemControl.MakeFixes(p.diagnosis_id)
                "fixing" -> ProblemControl.Fixing(p.fix_task, p.fix_line)
                else -> ProblemControl.Fix
            }
            return ProjectProblemRow(p.key, p.kind, p.line, p.open_, control)
        }
    }
}

/** The Make fixes sheet: which problem and which diagnosis holds its card. */
data class ProblemSheet(
    val project: String,
    val key: String,
    val diagnosis: Long,
    /** Why the last answer was refused; empty when none was. */
    val error: String = "",
    /** An answer was sent and has not come back. */
    val sending: Boolean = false,
)

// ---- the card of a problem ----

/** One part of a `fix` option: a change that is one task. */
data class ProblemFixPart(val title: String, val plan: String, val files: List<String>)

/** A `fix` option's parts and the route the agent recommends (`tasks`, `deep`, `strong`; empty: none named). */
data class ProblemFix(val parts: List<ProblemFixPart>, val routeHint: String, val routeWhy: String)

/** One way to carry out a fix: [route] is what the answer posts. [note] is where it waits or the model it runs on. */
data class RouteChoice(val route: String, val title: String, val note: String, val recommended: Boolean)

data class ProblemOption(
    /** 0-based; the answer sends `index + 1`. */
    val index: Int,
    val label: String,
    val recommended: Boolean,
    val fix: ProblemFix?,
)

/** The card a diagnosis holds, read from `DiagnosisView.card`. */
data class ProblemCardContent(
    val ask: String,
    /** The plan: the agent's account of what is wrong and what to do. */
    val why: String,
    val evidence: List<String>,
    val links: List<String>,
    val options: List<ProblemOption>,
    /** What each fix-now route runs on, as the daemon words it (`deep`, `strong`). */
    val routeModels: Map<String, String>,
) {
    /** The three buttons of a fix option, the agent's recommendation marked. Model text comes from the daemon only. */
    fun routeChoices(fix: ProblemFix): List<RouteChoice> = listOf(
        RouteChoice("tasks", TASKS_TITLE, TASKS_NOTE, fix.routeHint == "tasks"),
        RouteChoice("deep", DEEP_TITLE, routeModels["deep"].orEmpty(), fix.routeHint == "deep"),
        RouteChoice("strong", STRONG_TITLE, routeModels["strong"].orEmpty(), fix.routeHint == "strong"),
    )

    companion object {
        const val TASKS_TITLE = "File tasks"
        const val TASKS_NOTE = "waits in the pipeline queue"
        const val DEEP_TITLE = "Fix now: standard agents"
        const val STRONG_TITLE = "Fix now: strongest agent"

        /** Null when the text is empty or holds no `ask`. */
        fun parse(json: String): ProblemCardContent? {
            if (json.isEmpty()) return null
            val o = Codec.json(json) ?: return null
            val ask = o["ask"] as? String ?: return null
            fun strings(k: String) = (o[k] as? List<*>)?.mapNotNull { it as? String } ?: emptyList()
            val models = (o["route_models"] as? Map<*, *>)?.entries
                ?.mapNotNull { (k, v) -> if (k is String && v is String) k to v else null }?.toMap() ?: emptyMap()
            val options = (o["options"] as? List<*>)?.mapNotNull { it as? Map<*, *> }?.mapIndexed { i, op ->
                ProblemOption(i, op["label"] as? String ?: "", op["recommended"] as? Boolean ?: false, fixOf(op["action"] as? Map<*, *>))
            } ?: emptyList()
            return ProblemCardContent(ask, o["why"] as? String ?: "", strings("evidence"), strings("links"), options, models)
        }

        /** The `fix` action of an option's action: itself, or the one inside a compound. */
        private fun fixOf(a: Map<*, *>?): ProblemFix? {
            if (a == null) return null
            var act: Map<*, *> = a
            if (a["action"] == "compound") {
                act = (a["actions"] as? List<*>)?.mapNotNull { it as? Map<*, *> }?.firstOrNull { it["action"] == "fix" } ?: return null
            }
            if (act["action"] != "fix") return null
            val parts = (act["parts"] as? List<*>)?.mapNotNull { it as? Map<*, *> }?.map { p ->
                ProblemFixPart(p["title"] as? String ?: "", p["plan"] as? String ?: "", (p["files"] as? List<*>)?.mapNotNull { it as? String } ?: emptyList())
            } ?: emptyList()
            return ProblemFix(parts, act["route_hint"] as? String ?: "", act["route_why"] as? String ?: "")
        }
    }
}

// ---- the model ----

private fun problemId(project: String, key: String) = "$project/$key"

/** The control a row shows now: the daemon's, except that a Fix just pressed reads as Diagnosing… until a view says so itself. */
fun MonitorModel.problemControl(project: String, row: ProjectProblemRow, nowMs: Long = daemonNow()): ProblemControl {
    val at = problemsStarting[problemId(project, row.key)]
    if (row.control != ProblemControl.Fix || at == null) return row.control
    return ProblemControl.Diagnosing(0, Format.duration(maxOf(0L, nowMs - at)))
}

/** The address a row's control opens, counting the pending Fix as having none yet. */
fun MonitorModel.problemAddress(project: String, row: ProjectProblemRow): String? =
    if (problemControl(project, row) == row.control) row.controlAddress else null

/** `/projects/<project>/problems/<key>/<what>`: the colons of a key stay as they are (the CLI sends them so too). */
fun problemPath(project: String, key: String, what: String): String {
    fun enc(s: String) = URLEncoder.encode(s, "UTF-8").replace("+", "%20").replace("%3A", ":")
    return "/projects/${enc(project)}/problems/${enc(key)}/$what"
}

/** Fix: a strong-tier diagnosis of one red problem. */
fun MonitorModel.fixProblem(project: String, key: String) {
    if (readOnlyReason == null) problemsStarting = problemsStarting + (problemId(project, key) to daemonNow())
    problemNotice = null
    raw("POST", problemPath(project, key, "diagnose"), id = "problem-fix:${problemId(project, key)}", json = "{}")
}

/** Make fixes: open the sheet and ask for the diagnosis that holds the card. */
fun MonitorModel.openProblemSheet(project: String, key: String, diagnosis: Long) {
    problemSheet = ProblemSheet(project, key, diagnosis)
    problemNotice = null
    subscribe?.invoke()
}

fun MonitorModel.closeProblemSheet() {
    problemSheet = null
    subscribe?.invoke()
}

/** The sheet's choice: option [option] (1-based, as on the card) and, for a code change, the route `tasks`, `deep` or `strong`. */
fun MonitorModel.answerProblem(project: String, key: String, option: Int, route: String?, context: String = "") {
    val body = linkedMapOf<String, Any?>("option" to option)
    if (route != null) body["route"] = route
    if (context.isNotEmpty()) body["context"] = context
    if (problemSheet?.key == key) problemSheet = problemSheet?.copy(sending = true, error = "")
    raw("POST", problemPath(project, key, "answer"), id = "problem-answer:${problemId(project, key)}", json = Codec.body(body))
}

/** The diagnosis the page or the sheet needs a view of: the page's, else the sheet's once the diagnosis is stored. */
val MonitorModel.diagnosisSubscription: String?
    get() {
        (page as? Page.Diagnosis)?.let { return it.id }
        problemSheet?.takeIf { it.diagnosis != 0L }?.let { return it.diagnosis.toString() }
        return null
    }

/** The pushed view of the diagnosis: the transcript is merged by line id, so a push of the newest lines never drops older ones; a different diagnosis starts over. */
internal fun MonitorModel.noteDiagnosis(x: DiagnosisView) {
    if (diagnosisSubscription == null) return
    if (diagnosisView?.id != x.id) diagnosisMessages = emptyList()
    val merged = diagnosisMessages.toMutableList()
    for (m in x.transcript) {
        val row = ChatMessage.from(m)
        val at = merged.indexOfFirst { it.id == row.id }
        if (at >= 0) merged[at] = row else merged.add(row)
    }
    merged.sortBy { it.id }
    if (merged != diagnosisMessages) diagnosisMessages = merged
    if (diagnosisView != x) diagnosisView = x
}

/** The diagnosis as the chat transcript draws it. */
val MonitorModel.diagnosisTranscript: OwnerSessionTranscript
    get() = OwnerSessionTranscript(messages = diagnosisMessages, working = diagnosisView?.state == "running")

/** A pushed Projects view: a Fix stops reading as pending once its row is no longer `none` (or is gone). */
internal fun MonitorModel.settleProblems(v: ProjectsView) {
    if (problemsStarting.isEmpty()) return
    val live = HashSet<String>()
    for (c in v.cards) for (p in c.health?.problems.orEmpty()) {
        if (p.fix_state.isEmpty() || p.fix_state == "none") live += problemId(c.project, p.key)
    }
    val kept = problemsStarting.filterKeys { it in live }
    if (kept.size != problemsStarting.size) problemsStarting = kept
}

/** What the daemon said to a Fix, an answer or a chat opened from the diagnosis page. */
internal fun MonitorModel.handleProblems(r: CommandResult) {
    if (r.id.startsWith("problem-fix:")) {
        val k = r.id.removePrefix("problem-fix:")
        if (!r.ok) {
            problemsStarting = problemsStarting - k
            problemNotice = r.error
        }
    }
    if (r.id.startsWith("problem-answer:")) {
        if (r.ok) {
            problemSheet = null
            val body = Codec.json(r.json)
            problemNotice = (body?.get("said") as? String).orEmpty()
            subscribe?.invoke()
            // "Open a session": the daemon opened one, so show it.
            (body?.get("session") as? Number)?.let { openOwnerSession(it.toLong()) }
        } else {
            problemSheet = problemSheet?.copy(sending = false, error = r.error)
        }
    }
    if (r.id.startsWith("diagchat:")) {
        val opened = if (r.ok) OwnerSessionOpened.parse(r.json) else null
        if (opened != null) {
            diagnosisChatError = null
            openSession(opened.id, SessionOrigin.Diagnosis(r.id.removePrefix("diagchat:")), kind = opened.kind,
                seed = if (opened.created) opened.draft else null)
        } else if (!r.ok) {
            diagnosisChatError = r.error
        }
    }
}

/** Talk to it: open (or reuse) the owner chat about a diagnosis, then show it in the chat view. */
fun MonitorModel.talkToDiagnosis(id: String) {
    diagnosisChatError = null
    raw("POST", "/diagnoses/$id/chat", id = "diagchat:$id", json = "{}")
}
