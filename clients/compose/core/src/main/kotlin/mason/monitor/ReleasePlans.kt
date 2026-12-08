// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.Command
import mason.v1.PlanProgress
import mason.v1.ReleaseCommand
import org.json.JSONObject

/** What the plan picker holds while it is open. */
data class ReleasePlanState(
    val project: String,
    val train: String,
    val selected: List<Long>,
    /** `start` or `ask`. */
    val action: String = "start",
    val plans: List<String> = emptyList(),
    val error: String? = null,
    val busy: Boolean = false,
)

/** The pure rules of the release-plan picker (#1701). Same wording in `ReleasePlans.swift`. */
object ReleasePlans {
    val actions = listOf("start", "ask")
    const val LIST_ID = "release-plan-list"
    const val CREATE_ID = "release-plan-create"

    /** What happens when every task of the plan has landed. */
    fun completionSentence(action: String) =
        if (action == "ask") "When these land, you are asked whether to build." else "When these land, a private build starts by itself."

    fun actionLabel(action: String) = if (action == "ask") "Ask me" else "Build"

    fun toggled(selected: List<Long>, task: Long) = if (task in selected) selected - task else selected + task

    fun canCreate(s: ReleasePlanState, canAct: Boolean) = canAct && !s.busy && s.selected.isNotEmpty()

    fun disabledReason(canAct: Boolean): String? = if (canAct) null else "Only the owner on a connected monitor can make a release plan."

    /** "Plan 4: 2 of 3 landed, building when they land", one line per open plan of `plan-list`. */
    fun planLines(json: String): List<String> {
        val ps = runCatching { JSONObject(json).optJSONArray("plans") }.getOrNull() ?: return emptyList()
        return (0 until ps.length()).map { ps.getJSONObject(it) }.filter { it.optString("phase") != "closed" }.map { p ->
            val pr = p.optJSONObject("progress")
            val then = if (p.optString("action") == "ask") "asking you" else "building"
            "Plan ${p.opt("id") ?: "?"}: ${pr?.optInt("landed") ?: 0} of ${pr?.optInt("total") ?: 0} landed, $then when they land"
        }
    }

    fun progressLine(p: PlanProgress?): String? {
        if (p == null) return null
        if (p.label.isNotEmpty()) return p.label
        return if (p.total > 0) "build ${p.done} of ${p.total} steps" else null
    }
}

/** Tasks a plan may wait for: any task in the sidebar that has not landed, failed or been canceled. */
fun MonitorModel.releasePlanCandidates(): List<Long> =
    (sidebar?.sections ?: emptyList()).flatMap { it.rows }.filter { it.state !in setOf("landed", "canceled", "failed") }.map { it.id }.distinct().sorted()

/** Open the picker for the selected project's train, with [tasks] ticked. */
fun MonitorModel.openReleasePlan(train: String, tasks: List<Long> = emptyList()) {
    if (project.isEmpty()) return
    releasePlan = ReleasePlanState(project, train, tasks)
    if (canAct) raw("GET", "/releases/plans?project=$project&train=$train", id = ReleasePlans.LIST_ID)
}

fun MonitorModel.closeReleasePlan() { releasePlan = null }

fun MonitorModel.toggleReleasePlanTask(task: Long) {
    val s = releasePlan ?: return
    releasePlan = s.copy(selected = ReleasePlans.toggled(s.selected, task))
}

fun MonitorModel.setReleasePlanAction(a: String) { releasePlan = releasePlan?.copy(action = a) }

fun MonitorModel.createReleasePlan() {
    val s = releasePlan ?: return
    if (!ReleasePlans.canCreate(s, canAct)) return
    releasePlan = s.copy(busy = true, error = null)
    send(Command(
        id = ReleasePlans.CREATE_ID,
        release = ReleaseCommand(action = "plan-create", project = s.project, train = s.train, tasks = s.selected, plan_action = s.action),
    ))
}
