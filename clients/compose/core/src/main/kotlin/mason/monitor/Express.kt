// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.ProjectLanding
import mason.v1.TaskLanding

/** One task in the Express dialog's Land now list. */
data class ExpressRow(
    val task: Long,
    val key: String,
    val title: String,
    /** The running batch the task belongs to; 0 for a queued task. */
    val batch: Long,
    /** What Land now will do for it, in words. */
    val outcome: String,
    val canLand: Boolean,
)

/**
 * The Express dialog (#2820, as the Swift monitor's): one question, two choices. Land now lists the running batch's
 * tasks and the queued ones with checkboxes; Testing pause hands over to the testing pause dialog.
 */
data class ExpressDialog(
    val project: String,
    val screen: Screen = Screen.Choose,
    val rows: List<ExpressRow> = emptyList(),
    /** The running batch that offers Land now (0: none) and every task it holds. */
    val runningBatch: Long = 0,
    val batchTasks: List<Long> = emptyList(),
    val checked: Set<Long> = emptySet(),
    /** A testing pause is on: the first screen offers to end it. */
    val pauseActive: Boolean = false,
) {
    enum class Screen { Choose, LandNow }

    val batchRows: List<ExpressRow> get() = rows.filter { it.batch != 0L }
    val queuedRows: List<ExpressRow> get() = rows.filter { it.batch == 0L }
    val landable: List<Long> get() = rows.filter { it.canLand }.map { it.task }
    val allChecked: Boolean get() = landable.isNotEmpty() && landable.all { it in checked }

    /** The Check all box. */
    fun setAll(on: Boolean): ExpressDialog = copy(checked = if (on) landable.toSet() else emptySet())

    fun toggle(task: Long): ExpressDialog =
        if (task !in landable) this else copy(checked = if (task in checked) checked - task else checked + task)

    /** Confirm sends one `land_now_batch` when every task of the running batch is checked, otherwise one Land now per checked task. */
    val targets: List<LandNowTarget>
        get() {
            val out = mutableListOf<LandNowTarget>()
            var rest = checked
            if (runningBatch != 0L && batchTasks.isNotEmpty() && batchTasks.all { it in checked }) {
                out += LandNowTarget.Batch(runningBatch)
                rest = rest - batchTasks.toSet()
            }
            rows.filter { it.task in rest }.forEach { out += LandNowTarget.Task(it.task) }
            return out
        }

    val blocker: String? get() = if (checked.isEmpty()) "Check at least one task" else null

    /** The outcome lines of the checked tasks, shown before confirming. */
    val outcomeLines: List<String> get() = rows.filter { it.task in checked }.map { "${it.key}: ${it.outcome}" }

    companion object {
        const val QUESTION = "Land some of the current batch now, or pause testing for a larger set of tasks and test them all once they have landed?"
    }
}

/** Owner devices only. The one Express button of a project's landing card. */
@Suppress("UNUSED_PARAMETER")
fun MonitorModel.canExpress(c: ProjectLanding): Boolean = canAct

/** The buttons a project's landing card carries for going faster: exactly one, Express, for owners; none otherwise. */
fun MonitorModel.landingCardActions(c: ProjectLanding): List<String> = if (canExpress(c)) listOf("express") else emptyList()

/** The button is emphasised where the queue looks stuck and no pause is on. */
fun MonitorModel.expressEmphasised(c: ProjectLanding): Boolean = canAct && c.offer_testing_pause && activeTestingPause(c) == null

/** The button's words: the banner state while a pause is on. */
fun MonitorModel.expressLabel(c: ProjectLanding): String =
    activeTestingPause(c)?.let { "Testing paused: ${it.landed} of ${it.set_size} landed" } ?: "Express"

private fun expressOutcome(i: TaskLanding, c: ProjectLanding): String {
    val f = c.freezes.firstOrNull()
    if (f != null && f.fix_task != i.task) return "develop is frozen: only the fix lands"
    val b = c.batches.firstOrNull { it.id == i.batch && it.running }
    if (b != null) {
        if (b.phase == "red" || b.phase == "parked" || i.ci_state == "red") return "the batch is red: waits for the split"
        return "leaves batch #${b.id} and lands alone; lint and the build floor still run, its other tests run after the merge"
    }
    if (i.status == "in_batch") return "lands with its batch; remaining tests run after the merge"
    return "lands next; lint and the build floor still run, its tests run after the merge"
}

/** The dialog for a project; [only] opens the list with just that task checked. */
fun MonitorModel.expressDialog(project: String, only: Long? = null): ExpressDialog? {
    val c = landingCard(project) ?: return null
    val running = c.batches.firstOrNull { it.running && "land_now" in it.allowed_actions }
    fun row(i: TaskLanding, batch: Long) = ExpressRow(
        i.task, i.key.ifEmpty { "#${i.task}" }, i.title, batch, expressOutcome(i, c), "land_now" in i.allowed_actions,
    )
    val rows = mutableListOf<ExpressRow>()
    c.batches.firstOrNull { it.running }?.let { b ->
        b.tasks.forEach { t -> c.items.firstOrNull { it.task == t }?.let { rows += row(it, b.id) } }
    }
    c.items.filter { it.status != "in_batch" && rows.none { r -> r.task == it.task } }.forEach { rows += row(it, 0) }
    var d = ExpressDialog(project, rows = rows, runningBatch = running?.id ?: 0, batchTasks = running?.tasks.orEmpty(), pauseActive = activeTestingPause(c) != null)
    if (only != null) d = d.copy(screen = ExpressDialog.Screen.LandNow, checked = if (only in d.landable) setOf(only) else emptySet())
    return d
}

fun MonitorModel.askExpress(project: String, only: Long? = null) { expressAsk = expressDialog(project, only) }

fun MonitorModel.cancelExpress() { expressAsk = null }

/** The Testing pause choice: close this dialog and open the testing pause dialog. */
fun MonitorModel.expressChooseTestingPause() {
    val a = expressAsk ?: return
    expressAsk = null
    askTestingPause(a.project)
}

fun MonitorModel.expressChooseEndPause() {
    val a = expressAsk ?: return
    expressAsk = null
    askEndTestingPause(a.project)
}

/** A task's own Land now: the Express list with only that task checked, or the plain confirm when no card holds it. */
fun MonitorModel.askLandNowFromTask(id: Long) {
    val c = landing?.cards.orEmpty().firstOrNull { card -> card.items.any { it.task == id } }
    if (c != null && canExpress(c)) askExpress(c.project, only = id) else askLandNow(LandNowTarget.Task(id))
}

/** Confirm: send Land now for what is checked. */
fun MonitorModel.confirmExpress() {
    val a = expressAsk ?: return
    if (a.blocker != null) return
    expressAsk = null
    a.targets.forEach {
        when (it) {
            is LandNowTarget.Task -> landNow(it.id)
            is LandNowTarget.Batch -> landNowBatch(it.id)
        }
    }
    val n = a.checked.size
    landNotice = "Land now sent for $n task${if (n == 1) "" else "s"}"
}
