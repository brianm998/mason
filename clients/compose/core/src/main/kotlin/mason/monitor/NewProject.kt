// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.SessionUpdate
import org.json.JSONObject

// The New Project wizard's logic (#2119), with no window: what the daemon's `/newproject`
// endpoints and the session's notice rows say, the rules for when Create is allowed, and the
// words the window uses. The names, rules and words are those of the Swift MonitorCore
// (NewProject.swift, #2118). `NewProjectWindow` in the app only draws these.

private fun obj(s: String): Map<String, Any?>? = Codec.json(s)
private fun long(v: Any?): Long? = (v as? Number)?.toLong()
private fun int(v: Any?): Int = (v as? Number)?.toInt() ?: 0

@Suppress("UNCHECKED_CAST")
private fun objects(v: Any?): List<Map<String, Any?>> = (v as? List<*>)?.mapNotNull { it as? Map<String, Any?> } ?: emptyList()

private fun strings(v: Any?): List<String> = (v as? List<*>)?.mapNotNull { it as? String } ?: emptyList()

/** The words of the wizard, in one place (the Swift client's, word for word). */
object NewProjectWords {
    /** Create's reason while the brief waits for the owner's yes (the agent calls `ready_to_create` only after it). */
    const val confirmBrief = "Waiting for you to confirm the brief in the chat."
    const val title = "New Project"
    const val menuItem = "New Project…"
    const val pickerEntry = "Start a new project"
    /** The two top-bar buttons (the Swift client's, word for word). */
    const val addExistingButton = "Add Existing Project"
    const val newProjectButton = "New Project"
    const val brief = "Brief"
    const val machines = "Machines"
    const val setup = "Setup"
    const val starterTasks = "Starter tasks"
    const val create = "Create"
    const val recheck = "Re-check"
    const val approveAll = "Approve all"
    const val approveSelected = "Approve selected"
    const val openProject = "Open project"
    const val intro = "Tell the agent what you want to build. It asks what it needs, checks that your machines can build it, and creates the repository when you press Create."
    const val secretNote = "Never type a secret here: a token step says which file to create, and the check confirms it."

    fun steps(n: Int): String = "$n step${if (n == 1) "" else "s"} for you"

    /** The Setup label: the open steps, or that all are done. */
    fun stepsLabel(total: Int, open: Int): String =
        if (open > 0) steps(open) else if (total == 1) "Step done" else "All $total steps done"

    fun checks(passed: Int, failed: Int): String = if (failed > 0) "$passed passed, $failed failed" else "$passed passed"

    /** The composer text a field's pencil puts in. */
    fun change(field: String): String = "Change $field to "

    fun verdict(v: MachineVerdict): String = when (v) {
        MachineVerdict.BUILDS_AND_TESTS -> "builds and tests"
        MachineVerdict.BUILDS_ONLY -> "builds only"
        MachineVerdict.CANNOT -> "cannot"
    }
}

// ---- the brief ----

data class BriefField(val key: String, val label: String, val value: String)

data class NewProjectBrief(val fields: List<BriefField> = emptyList()) {
    companion object {
        private val known = listOf(
            "name" to "Name", "summary" to "What it is", "platforms" to "Platforms", "host" to "Where it lives",
            "private" to "Private", "root" to "Folder", "base" to "Base branch", "test" to "Test command",
        )

        private fun text(v: Any?): String = when (v) {
            is List<*> -> v.joinToString(", ") { "$it" }
            is Boolean -> if (v) "yes" else "no"
            is Double -> if (v == Math.rint(v)) v.toLong().toString() else v.toString()
            else -> "$v"
        }

        /** From the daemon's `brief` object; the agent's own bookkeeping (keys beginning `_`) is left out. */
        fun from(o: Map<*, *>?): NewProjectBrief {
            if (o == null) return NewProjectBrief()
            val out = mutableListOf<BriefField>()
            val seen = mutableSetOf<String>()
            for ((k, label) in known) {
                val v = o[k] ?: continue
                out += BriefField(k, label, text(v)); seen += k
            }
            for (k in o.keys.filterIsInstance<String>().sorted()) {
                if (k in seen || k.startsWith("_")) continue
                val v = o[k] ?: continue
                out += BriefField(k, k.replace('_', ' ').replaceFirstChar { it.uppercase() }.let { l -> l.split(' ').joinToString(" ") { w -> w.replaceFirstChar { c -> c.uppercase() } } }, text(v))
            }
            return NewProjectBrief(out)
        }
    }
}

// ---- the assessment ----

enum class MachineVerdict(val wire: String) {
    BUILDS_AND_TESTS("can_build_and_test"), BUILDS_ONLY("can_build"), CANNOT("cannot");

    companion object { fun from(s: String?): MachineVerdict = entries.firstOrNull { it.wire == s } ?: CANNOT }
}

data class MissingItem(val what: String, val how: String)

data class MachineAssessment(val machine: String, val verdict: MachineVerdict, val why: String, val missing: List<MissingItem> = emptyList())

data class NewProjectAssessment(
    val machines: List<MachineAssessment> = emptyList(),
    val placement: String = "",
    val blocking: Boolean = false,
) {
    companion object {
        fun from(o: Map<*, *>): NewProjectAssessment = NewProjectAssessment(
            machines = objects(o["machines"]).map { m ->
                MachineAssessment(
                    m["machine"] as? String ?: "?", MachineVerdict.from(m["verdict"] as? String), m["why"] as? String ?: "",
                    objects(m["missing"]).map { MissingItem(it["what"] as? String ?: "", it["how"] as? String ?: "") },
                )
            },
            placement = o["placement"] as? String ?: "",
            blocking = o["blocking"] as? Boolean ?: false,
        )
    }
}

// ---- setup steps ----

/** One setup step of the session, as `GET /newproject/{id}/steps` gives it. */
data class NewProjectStep(
    val n: Int,
    val host: String = "",
    val dir: String = "",
    val run: String = "",
    val why: String = "",
    val expect: String = "",
    val url: String = "",
    val check: String = "",
    /** `pending`, `done`, `skipped` or `changed`. */
    val state: String = "pending",
    val note: String = "",
    val passed: Boolean = false,
    /** `ok`, `failed`, `unknown`, or "" when there was no check run. */
    val checkStatus: String = "",
    val checkText: String = "",
) {
    val hasCheck: Boolean get() = check.isNotEmpty()

    /** What the step's last check said, in words. */
    val checkWords: String?
        get() = when (checkStatus) {
            "ok" -> "passed" + if (checkText.isEmpty()) "" else ": $checkText"
            "failed" -> "failed: $checkText"
            "unknown" -> "can't verify" + if (checkText.isEmpty()) "" else ": $checkText"
            else -> null
        }
}

data class NewProjectSteps(val version: Int = 0, val why: String = "", val steps: List<NewProjectStep> = emptyList()) {
    val failed: Int get() = steps.count { it.checkStatus == "failed" }

    /** Steps that are settled: passed, or skipped. */
    val passedCount: Int get() = steps.count { it.passed }

    /** Steps still open: not passed and not skipped. */
    val openCount: Int get() = steps.count { !it.passed }

    /** The Setup label for these steps. */
    val label: String get() = NewProjectWords.stepsLabel(steps.size, openCount)

    /** The steps with a check that keep Create from going ahead. */
    val blocking: List<NewProjectStep> get() = steps.filter { it.hasCheck && !it.passed }

    companion object {
        fun parse(json: String): NewProjectSteps? {
            val o = obj(json) ?: return null
            return NewProjectSteps(int(o["version"]), o["why"] as? String ?: "", objects(o["steps"]).map { v ->
                @Suppress("UNCHECKED_CAST")
                val d = v["step"] as? Map<String, Any?> ?: emptyMap()
                val c = v["check"] as? Map<*, *>
                NewProjectStep(
                    n = int(v["n"]), host = d["host"] as? String ?: "", dir = d["dir"] as? String ?: "", run = d["run"] as? String ?: "",
                    why = d["why"] as? String ?: "", expect = d["expect"] as? String ?: "", url = d["url"] as? String ?: "",
                    check = d["check"] as? String ?: "", state = v["state"] as? String ?: "pending", note = v["note"] as? String ?: "",
                    passed = v["passed"] as? Boolean ?: false,
                    checkStatus = c?.get("status") as? String ?: "", checkText = c?.get("text") as? String ?: "",
                )
            })
        }
    }
}

// ---- starter tasks ----

data class StarterTask(
    val key: String,
    val title: String,
    val body: String,
    val after: List<String> = emptyList(),
    val priority: String = "normal",
    /** The task id once it is filed. */
    val filed: Long? = null,
)

data class NewProjectTasks(
    val version: Int = 0,
    val tasks: List<StarterTask> = emptyList(),
    val project: String? = null,
    val proofTask: Long? = null,
) {
    /** How far a task is indented: one level more than the deepest task it waits for. */
    fun depth(t: StarterTask): Int = depth(t, emptySet())

    private fun depth(t: StarterTask, seen: Set<String>): Int {
        if (t.key in seen) return 0
        return t.after.mapNotNull { k -> tasks.firstOrNull { it.key == k } }.maxOfOrNull { depth(it, seen + t.key) + 1 } ?: 0
    }

    val allFiled: Boolean get() = tasks.isNotEmpty() && tasks.all { it.filed != null }

    companion object {
        fun parse(json: String): NewProjectTasks? {
            val o = obj(json) ?: return null
            return NewProjectTasks(
                int(o["version"]),
                objects(o["tasks"]).map {
                    StarterTask(it["key"] as? String ?: "", it["title"] as? String ?: "", it["body"] as? String ?: "",
                        strings(it["after"]), it["priority"] as? String ?: "normal", long(it["filed"]))
                },
                o["project"] as? String, long(o["proof_task"]),
            )
        }
    }
}

// ---- Create ----

/** What Create answered. */
data class NewProjectCreated(
    val project: String,
    val dir: String = "",
    val url: String? = null,
    val warnings: List<String> = emptyList(),
    val proofTask: Long? = null,
) {
    companion object {
        fun parse(json: String): NewProjectCreated? {
            val o = obj(json) ?: return null
            val p = o["project"] as? String ?: return null
            return NewProjectCreated(p, o["dir"] as? String ?: "", o["url"] as? String, strings(o["warnings"]), long(o["proof_task"]))
        }
    }
}

object NewProjectRules {
    /**
     * Create is allowed once the agent called `ready_to_create`, the assessment does not block, and
     * every step with a check has passed or been skipped. Not while it runs or after it is done.
     */
    fun canCreate(ready: Boolean, blocked: Boolean, steps: List<NewProjectStep>, creating: Boolean = false, created: Boolean = false): Boolean =
        whyNotCreate(ready, blocked, steps, creating, created) == null

    /** Why Create is disabled, in words; null when it is enabled. */
    fun whyNotCreate(ready: Boolean, blocked: Boolean, steps: List<NewProjectStep>, creating: Boolean = false, created: Boolean = false): String? {
        if (created) return "The project is created."
        if (creating) return "Creating…"
        if (blocked) return "No machine can test this project yet."
        val open = steps.filter { it.hasCheck && !it.passed }
        if (open.isNotEmpty()) {
            return "Setup step${if (open.size == 1) "" else "s"} ${open.joinToString(", ") { it.n.toString() }} still to pass or skip."
        }
        if (!ready) return NewProjectWords.confirmBrief
        return null
    }

    /** True when the reason Create is disabled is something the owner must do (shown in the attention colour). */
    fun createReasonNeedsOwner(ready: Boolean, blocked: Boolean, steps: List<NewProjectStep>, creating: Boolean = false, created: Boolean = false): Boolean {
        if (created || creating || blocked) return false
        return whyNotCreate(ready, blocked, steps) != null
    }
}

// ---- the window's state ----

/** What a notice row asks the model to fetch again. */
data class NewProjectRefresh(val steps: Boolean = false, val tasks: Boolean = false)

data class NewProjectState(
    val session: Long? = null,
    /** The Start button was pressed and the session is not open yet. */
    val starting: Boolean = false,
    val brief: NewProjectBrief = NewProjectBrief(),
    val ready: Boolean = false,
    val assessment: NewProjectAssessment? = null,
    val assessing: Boolean = false,
    /** Why the daemon says no machine can test it (the red line). */
    val blockedReason: String? = null,
    val steps: NewProjectSteps = NewProjectSteps(),
    /** Steps were revised after the owner first saw a list. */
    val stepsRevised: Boolean = false,
    val tasks: NewProjectTasks = NewProjectTasks(),
    val creating: Boolean = false,
    val created: NewProjectCreated? = null,
    /** Progress notices shown beside Create. */
    val progress: List<String> = emptyList(),
    val error: String? = null,
    val selectedTasks: Set<String> = emptySet(),
    val expandedTasks: Set<String> = emptySet(),
    val approved: List<Long> = emptyList(),
    val approving: Boolean = false,
) {
    val blocked: Boolean get() = blockedReason != null || assessment?.blocking == true

    val canCreate: Boolean
        get() = session != null && NewProjectRules.canCreate(ready, blocked, steps.steps, creating, created != null)

    val createReasonNeedsOwner: Boolean get() = NewProjectRules.createReasonNeedsOwner(ready, blocked, steps.steps, creating, created != null)
    val createDisabledReason: String? get() = NewProjectRules.whyNotCreate(ready, blocked, steps.steps, creating, created != null)

    /** Approve acts on the selected tasks, or all that are not filed yet. */
    val canApprove: Boolean get() = created != null && !approving && tasks.tasks.any { it.filed == null }

    /** `GET /newproject/{id}`: the brief, readiness, assessment and the blocking reason. */
    fun applyShow(json: String): NewProjectState {
        val o = obj(json) ?: return this
        val id = long((o["session"] as? Map<*, *>)?.get("id"))
        return copy(
            session = id ?: session,
            brief = NewProjectBrief.from(o["brief"] as? Map<*, *>),
            ready = o["ready"] as? Boolean ?: false,
            assessment = (o["assessment"] as? Map<*, *>)?.let(NewProjectAssessment::from),
            blockedReason = o["blocked"] as? String,
        )
    }

    fun applySteps(new: NewProjectSteps): NewProjectState =
        copy(steps = new, stepsRevised = stepsRevised || (steps.version > 0 && new.version > steps.version))

    fun applyTasks(new: NewProjectTasks): NewProjectState {
        val keys = new.tasks.map { it.key }.toSet()
        return copy(tasks = new, selectedTasks = selectedTasks.intersect(keys), expandedTasks = expandedTasks.intersect(keys))
    }

    /** The notice rows of the session: each says one thing happened. Also says what to fetch again. */
    fun applyNotices(rows: List<ChatMessage>): Pair<NewProjectState, NewProjectRefresh> {
        var s = this
        var steps = false
        var tasks = false
        for (m in rows) {
            if (m.kind != "notice") continue
            val meta = m.meta
            when (m.what) {
                "brief" -> s = s.copy(brief = NewProjectBrief.from(meta["brief"] as? Map<*, *>), ready = meta["ready"] as? Boolean ?: false)
                "ready" -> s = s.copy(
                    brief = (meta["brief"] as? Map<*, *>)?.let { NewProjectBrief.from(it) } ?: s.brief,
                    ready = true,
                )
                "assessment" -> s = s.copy(
                    assessing = false,
                    assessment = (meta["assessment"] as? Map<*, *>)?.let(NewProjectAssessment::from),
                    blockedReason = meta["reason"] as? String,
                )
                "steps", "step_check_failed" -> steps = true
                "tasks", "tasks_approved" -> tasks = true
                "creating_repo", "repo_created", "repo_reused", "repo_local", "registered", "proof_filed", "progress" ->
                    if (m.text.isNotEmpty()) s = s.copy(progress = s.progress + m.text)
                "create_failed" -> s = s.copy(creating = false, error = meta["error"] as? String ?: m.text)
            }
        }
        return s to NewProjectRefresh(steps, tasks)
    }

    fun applyCreated(json: String): NewProjectState {
        val c = NewProjectCreated.parse(json) ?: return copy(creating = false, error = "The daemon's answer had no project.")
        return copy(creating = false, created = c, error = null)
    }

    fun applyApproved(json: String): NewProjectState {
        val o = obj(json) ?: return copy(approving = false)
        val filed = objects(o["filed"]).mapNotNull { long(it["task"]) }
        return copy(approving = false, approved = approved + filed, selectedTasks = emptySet())
    }

    fun toggleSelected(key: String): NewProjectState = copy(selectedTasks = if (key in selectedTasks) selectedTasks - key else selectedTasks + key)

    fun toggleExpanded(key: String): NewProjectState = copy(expandedTasks = if (key in expandedTasks) expandedTasks - key else expandedTasks + key)

    /** The body of the approve call: the selected tasks, or none (all). */
    val approveBody: String
        get() {
            if (selectedTasks.isEmpty()) return "{}"
            val keys = tasks.tasks.map { it.key }.filter { it in selectedTasks }
            return JSONObject().put("keys", org.json.JSONArray(keys)).toString()
        }
}

// ---- the model's calls ----

/** File > New Project… and the picker's "+" menu: owner only, desktop only, like Add Project. */
val MonitorModel.canStartNewProject: Boolean get() = canAct && addProjectAvailable

/** Show the window (the start form when no session is open yet). */
fun MonitorModel.openNewProjectWindow() {
    if (!canStartNewProject) return
    newProjectWindow = true
}

/** Close the window; the session (and the wizard's state) stays open. */
fun MonitorModel.closeNewProjectWindow() { newProjectWindow = false }

/** Start a session (the agent's first message is [prompt], or the daemon's default). */
fun MonitorModel.startNewProject(prompt: String = "") {
    if (!canStartNewProject) return
    val cur = newProject
    if (cur?.session != null || cur?.starting == true) return
    newProject = NewProjectState(starting = true)
    val p = prompt.trim()
    raw("POST", "/newproject", id = "np-open", json = if (p.isEmpty()) "{}" else JSONObject().put("prompt", p).toString())
}

/** Show a New Project session that is already open (the Active sessions panel's entry). */
fun MonitorModel.resumeNewProject(id: Long) {
    if (!canStartNewProject) return
    newProjectWindow = true
    if (newProject?.session == id) { attachNewProject(id); return }
    newProject = NewProjectState(session = id)
    attachNewProject(id)
}

/** Forget the window's state once the owner is done (the session itself is not ended). */
fun MonitorModel.dismissNewProject() {
    newProject = null
    newProjectWindow = false
    if (ownerSessionDialog != null) closeOwnerSession()
}

fun MonitorModel.attachNewProject(id: Long) {
    if (ownerSessionDialog != id) openOwnerSession(id)
    refreshNewProject()
}

/** Fetch the brief, the steps and the tasks. */
fun MonitorModel.refreshNewProject() {
    val id = newProject?.session ?: return
    raw("GET", "/newproject/$id", id = "np-show")
    raw("GET", "/newproject/$id/steps", id = "np-steps")
    raw("GET", "/newproject/$id/tasks", id = "np-tasks")
}

/** Re-check: ask the daemon for the machines' inventory; the agent judges it. */
fun MonitorModel.assessNewProject() {
    val id = newProject?.session ?: return
    newProject = newProject?.copy(assessing = true)
    raw("POST", "/newproject/$id/assess", id = "np-assess", json = "{}")
}

fun MonitorModel.createNewProject() {
    val s = newProject ?: return
    val id = s.session ?: return
    if (!s.canCreate) return
    newProject = s.copy(creating = true, error = null, progress = emptyList())
    raw("POST", "/newproject/$id/create", id = "np-create", json = "{}")
}

/** Tick step [n] done or skipped; the daemon runs its check. */
fun MonitorModel.markNewProjectStep(n: Int, state: String, note: String = "") {
    val id = newProject?.session ?: return
    val o = JSONObject().put("state", state)
    if (note.isNotEmpty()) o.put("note", note)
    raw("POST", "/newproject/$id/steps/$n", id = "np-step:$n", json = o.toString())
}

fun MonitorModel.removeStarterTask(n: Int) {
    val id = newProject?.session ?: return
    raw("POST", "/newproject/$id/tasks/$n", id = "np-task:$n", json = "{\"remove\":true}")
}

fun MonitorModel.editStarterTask(n: Int, title: String, body: String) {
    val id = newProject?.session ?: return
    raw("POST", "/newproject/$id/tasks/$n", id = "np-task:$n", json = JSONObject().put("title", title).put("body", body).toString())
}

/** Approve the selected tasks, or with [all] every task not filed yet. */
fun MonitorModel.approveStarterTasks(all: Boolean = false) {
    var s = newProject ?: return
    val id = s.session ?: return
    if (all) s = s.copy(selectedTasks = emptySet())
    if (!s.canApprove) return
    newProject = s.copy(approving = true, selectedTasks = s.selectedTasks)
    raw("POST", "/newproject/$id/tasks/approve", id = "np-approve", json = s.approveBody)
}

/** Open the created project's page: home filtered to it. */
fun MonitorModel.openNewProjectCreated() {
    val c = newProject?.created ?: return
    project = c.project
    subscribe?.invoke()
    goHome()
    newProjectWindow = false
}

fun MonitorModel.selectStarterTask(key: String) { newProject = newProject?.toggleSelected(key) }
fun MonitorModel.expandStarterTask(key: String) { newProject = newProject?.toggleExpanded(key) }

/** A pushed update of the session the window follows. */
internal fun MonitorModel.newProjectObserve(u: SessionUpdate) {
    val s = newProject ?: return
    if (s.session == null || s.session != u.session) return
    applyNewProjectNotices(u.messages.map { ChatMessage.from(it) })
}

internal fun MonitorModel.applyNewProjectNotices(rows: List<ChatMessage>) {
    val s = newProject ?: return
    val (next, r) = s.applyNotices(rows)
    newProject = next
    val id = next.session ?: return
    if (r.steps) raw("GET", "/newproject/$id/steps", id = "np-steps")
    if (r.tasks) raw("GET", "/newproject/$id/tasks", id = "np-tasks")
}

/** The daemon's `error` text (and a partial answer's words) when the call was refused. */
internal fun newProjectError(json: String, fallback: String): String {
    val e = obj(json)?.get("error") as? String
    return if (!e.isNullOrEmpty()) e else fallback
}

internal fun MonitorModel.newProjectResult(r: mason.v1.CommandResult) {
    val s = newProject ?: return
    fun fail(m: String) { newProject = newProject?.copy(error = m) }
    when {
        r.id == "np-open" -> {
            newProject = s.copy(starting = false)
            val o = if (r.ok) OwnerSessionOpened.parse(r.json) else null
            if (o != null) {
                newProject = newProject?.copy(session = o.id)
                attachNewProject(o.id)
            } else {
                newProject = null
                ownerSessionError = if (r.ok) "The daemon's answer had no session." else r.error
            }
        }
        r.id == "np-show" -> if (r.ok) newProject = s.applyShow(r.json) else fail(r.error)
        r.id == "np-steps" -> if (r.ok) NewProjectSteps.parse(r.json)?.let { newProject = s.applySteps(it) }
        r.id == "np-tasks" -> if (r.ok) NewProjectTasks.parse(r.json)?.let { newProject = s.applyTasks(it) }
        r.id == "np-assess" -> if (!r.ok) newProject = s.copy(assessing = false, error = r.error)
        r.id == "np-create" -> if (r.ok) { newProject = s.applyCreated(r.json); refreshNewProject() }
            else newProject = s.copy(creating = false, error = newProjectError(r.json, r.error))
        r.id == "np-approve" -> if (r.ok) {
            newProject = s.applyApproved(r.json)
            s.session?.let { raw("GET", "/newproject/$it/tasks", id = "np-tasks") }
        } else newProject = s.copy(approving = false, error = newProjectError(r.json, r.error))
        r.id.startsWith("np-step:") ->
            if (r.ok) NewProjectSteps.parse(r.json)?.let { newProject = s.applySteps(it).copy(error = null) } else fail(r.error)
        r.id.startsWith("np-task:") ->
            if (r.ok) NewProjectTasks.parse(r.json)?.let { newProject = s.applyTasks(it).copy(error = null) } else fail(r.error)
    }
}

/** Put a wizard state in place (the window's tests draw any state). */
fun MonitorModel.setNewProjectForTest(s: NewProjectState?) { newProject = s }
