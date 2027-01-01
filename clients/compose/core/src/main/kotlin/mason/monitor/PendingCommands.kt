// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.Command
import mason.v1.CommandResult
import mason.v1.DecisionCard
import mason.v1.TaskRow

/** How far a pending command has got. */
enum class PendingStage {
    /** Written (or about to be); no answer yet. */
    SENDING,
    /** masond accepted it; waiting for a view in which the task has changed. */
    ACCEPTED,
    /** The connection went away before an answer. */
    NOT_SENT,
}

/**
 * A command the owner sent that masond has not finished with (task #522). The model records it
 * before the command is written, so the control that was pressed redraws on the same frame.
 */
data class PendingCommand(
    val id: String,
    /** The row's action name: "approve", "retry", "cancel", "land_now", ... */
    val action: String,
    /** The task it is about. */
    val task: Long,
    val sentMs: Long,
    val stage: PendingStage = PendingStage.SENDING,
    /** The task's state and allowed actions when the command was sent. */
    val baseline: String = "",
    val viewsSeen: Int = 0,
    /** For an answer: the text sent ("2" for option 2), so the pressed option's row can say so. */
    val answerText: String = "",
    /** For a command about a named target (a provider, setting, device...): its key `kind:name`; null for a task's. */
    val named: String? = null,
    /** For a provider pause or resume: the paused flag the view must show before this ends. */
    val expectPaused: Boolean? = null,
) {
    /** What the control says while this is pending. */
    val label: String
        get() = if (answerText == DROP_WAIT_TEXT && stage == PendingStage.SENDING) "Dropping the wait…" else when (stage) {
            PendingStage.SENDING -> if (named == null) verbs(action).first else namedVerbs(action).first
            PendingStage.ACCEPTED ->
                if (named == null) verbs(action).second + ", waiting for the pipeline…" else namedVerbs(action).second + ", waiting for the view…"
            PendingStage.NOT_SENT -> "Not sent: reconnecting"
        }

    companion object {
        /** [answerText] of the command that drops an answer's wait. */
        const val DROP_WAIT_TEXT = "drop_wait"

        /** How many later sidebar or task views are waited for before the action is offered again. */
        const val VIEWS_TO_WAIT = 3

        /** How long a sent command may go without an answer before it is dropped and the control freed. */
        const val ANSWER_TIMEOUT_MS = 30_000L

        const val TIMEOUT_MESSAGE = "No answer from masond in 30 s; press again to resend"

        /** Where a refusal of this action is drawn: the decision card, the landing page or the task page; null for an action that is not tracked. */
        fun refusalShownAt(action: String): String? = when (action) {
            "answer" -> "decision card"
            "land_now_batch" -> "landing page"
            "cancel", "retry", "approve", "reject", "explore_anyway", "diagnose", "skip_test", "skip_all_tests",
            "land_now", "force", "unblock", "block", "revive", "defer", "undefer", "set_placement", "set_priority" -> "task page"
            else -> null
        }

        /** The kind of a model server's start and stop: they end on the live view, not the usage view. */
        const val SERVER_KIND = "provider-server"

        /** The body that marks a start as cancelling a waiting stop, for the control's words. */
        const val KEEP_RUNNING_BODY = "{\"keep\":true}"

        /** A batch's place among the task ids a pending command is kept under: batch and task ids are both small numbers, so a batch's is lifted clear of every task's. */
        fun batchKey(batch: Long): Long = (1L shl 62) or batch

        /** The key a command about a named target is kept under (a provider, device, setting). Same keys as the Swift monitor. */
        fun namedKey(kind: String, name: String): String = "$kind:$name"

        /** The verbs of commands about a named target. Anything without a better verb: "Working on it…". Same words as the Swift monitor. */
        fun namedVerbs(action: String): Pair<String, String> = when (action) {
            "pause", "pause_provider" -> "Pausing…" to "Paused"
            "resume", "resume_provider" -> "Resuming…" to "Resumed"
            "stop_server" -> "Stopping…" to "Stopped"
            "start_server" -> "Starting…" to "Started"
            "keep_server" -> "Keeping it running…" to "Kept running"
            "order_providers" -> "Saving order…" to "Order saved"
            "close_window" -> "Closing window…" to "Window closed"
            "add_provider" -> "Adding…" to "Added"
            "remove_provider" -> "Removing…" to "Removed"
            "test_provider" -> "Testing…" to "Tested"
            "move_task" -> "Moving…" to "Moved"
            "set_routing", "set_policy", "set_limit", "set_gate", "save_settings", "save_remote", "save_review", "save_notify" -> "Saving…" to "Saved"
            "set_tier_model" -> "Saving model…" to "Model saved"
            "set_provider_label" -> "Saving name…" to "Name saved"
            "revoke_device" -> "Revoking…" to "Revoked"
            "add_task" -> "Filing…" to "Filed"
            "answer" -> "Sending answer…" to "Answer sent"
            "pair_code" -> "Making code…" to "Code made"
            "update" -> "Updating…" to "Update started"
            else -> "Working on it…" to "Done"
        }

        /** A command about a named target; [exclusive] is false for background-ish traffic that may overlap. */
        data class NamedTarget(val action: String, val kind: String, val name: String, val expectPaused: Boolean? = null) {
            val key: String get() = namedKey(kind, name)
        }

        /**
         * The named target a raw write (POST/PUT/DELETE) is about; null for a read and for the announcer's claim and chat messages
         * (which show their own working state). A path with no better target is still tracked, as "Working on it…", so a new one is never silent.
         */
        fun describeRaw(method: String, path: String): NamedTarget? {
            val m = method.uppercase()
            if (m != "POST" && m != "PUT" && m != "DELETE") return null
            val seg = path.substringBefore('?').split('/').filter { it.isNotEmpty() }
            val first = seg.firstOrNull() ?: return null
            if (path == "/announce/claim") return null
            if (first == "sessions" && seg.last() == "messages") return null
            fun t(a: String, k: String, n: String, paused: Boolean? = null) = NamedTarget(a, k, n, paused)
            return when {
                first == "providers" && seg.size == 1 -> t("add_provider", "providers", "add")
                first == "providers" && seg.size == 2 && seg[1] == "order" -> t("order_providers", "providers", "order")
                first == "providers" && seg.size == 3 && seg[2] == "pause" -> t("pause_provider", "provider", seg[1], true)
                first == "providers" && seg.size == 3 && seg[2] == "resume" -> t("resume_provider", "provider", seg[1], false)
                first == "providers" && seg.size == 4 && seg[2] == "server" && (seg[3] == "stop" || seg[3] == "start") ->
                    t(seg[3] + "_server", SERVER_KIND, seg[1])
                first == "providers" && seg.size == 3 && seg[2] == "test" -> t("test_provider", "provider", seg[1])
                first == "llm" && seg.size == 2 && seg[1] == "routing" -> t("set_routing", "setting", "routing")
                first == "llm" && seg.size == 2 && seg[1] == "policy" -> t("set_policy", "setting", "policy")
                first == "tasks" && seg.size == 3 && seg[2] == "move" -> t("move_task", "provider-move", seg[1])
                first == "projects" && seg.size >= 3 && seg[2] == "editor" -> t("editor_" + seg.drop(3).joinToString("_"), "editor", seg[1])
                first == "devices" && seg.size == 3 && seg[2] == "revoke" -> t("revoke_device", "device", seg[1])
                first == "pair" -> t("pair_code", "pairing", "code")
                first == "review" && seg.size == 1 -> t("save_review", "setting", "review")
                first == "remote" && seg.size == 1 -> t("save_remote", "setting", "remote:$path")
                first == "notify" && seg.size == 2 && seg[1] == "settings" -> t("save_notify", "setting", "notify")
                first == "update" -> t("update", "update", seg.joinToString("/"))
                else -> t("raw_" + seg.joinToString("_"), seg[0], seg.joinToString("/"))
            }
        }

        /** The named target of a typed command that is not about one task; null for the task ones and anything untracked. */
        fun describeNamed(c: Command): NamedTarget? = when {
            c.add_task != null -> NamedTarget("add_task", "project", c.add_task!!.project)
            c.close_window != null -> NamedTarget("close_window", "close_window", c.close_window!!.project)
            c.set_tier_model != null -> c.set_tier_model!!.let { NamedTarget("set_tier_model", "tier-model", "${it.adapter_}/${it.tier}/${it.level}") }
            c.set_provider_label != null -> NamedTarget("set_provider_label", "provider-label", c.set_provider_label!!.name)
            c.pause != null -> NamedTarget("pause", "work", c.pause!!.project)
            c.resume != null -> NamedTarget("resume", "work", c.resume!!.project)
            c.set_limit != null -> NamedTarget("set_limit", "limit", c.set_limit!!.resource)
            c.set_gate != null -> NamedTarget("set_gate", "gate", c.set_gate!!.name)
            c.pay_debt != null -> NamedTarget("pay_debt", "debt", c.pay_debt!!.debt.toString())
            c.waive_debt != null -> NamedTarget("waive_debt", "debt", c.waive_debt!!.debt.toString())
            c.release != null -> c.release!!.let { x -> NamedTarget("release_" + x.action, "release", listOf(x.project, x.train, x.action, x.id).joinToString("/")) }
            c.raw != null -> describeRaw(c.raw!!.method, c.raw!!.path)?.let {
                if (it.action == "start_server" && c.raw!!.json == KEEP_RUNNING_BODY) it.copy(action = "keep_server") else it
            }
            else -> null
        }

        fun verbs(action: String): Pair<String, String> = when (action) {
            "approve" -> "Approving…" to "Approved"
            "reject" -> "Rejecting…" to "Rejected"
            "retry" -> "Retrying…" to "Retried"
            "cancel" -> "Cancelling…" to "Cancelled"
            "defer" -> "Deferring…" to "Deferred"
            "undefer" -> "Restoring…" to "Restored"
            "revive" -> "Reviving…" to "Revived"
            "explore_anyway" -> "Exploring…" to "Asked to explore"
            "land_now", "land_now_batch" -> "Landing…" to "Landing requested"
            "force" -> "Forcing…" to "Forced"
            "skip_test" -> "Skipping…" to "Skipped"
            "skip_all_tests" -> "Skipping all testing…" to "Immune to testing"
            "answer" -> "Sending answer…" to "Answer sent"
            "diagnose" -> "Asking…" to "Diagnosis started"
            "block" -> "Adding blocker…" to "Blocker added"
            "unblock" -> "Releasing…" to "Released"
            "pause" -> "Pausing…" to "Paused"
            "resume" -> "Resuming…" to "Resumed"
            "set_placement" -> "Changing where runs go…" to "Changed"
            "set_priority" -> "Changing priority…" to "Priority changed"
            "set_limit" -> "Saving…" to "Saved"
            "add_task" -> "Filing…" to "Filed"
            else -> action.replace('_', ' ').let { "$it…" to it }
        }

        /** The action and task a command is about; null for one that is not about one task (pause, limits, add task, raw), which is not tracked. */
        fun describe(c: Command): Pair<String, Long>? = when {
            c.cancel != null -> "cancel" to c.cancel!!.task
            c.retry != null -> "retry" to c.retry!!.task
            c.approve != null -> "approve" to c.approve!!.task
            c.approve_hold != null -> "approve" to c.approve_hold!!.task
            c.reject != null -> "reject" to c.reject!!.task
            c.explore_anyway != null -> "explore_anyway" to c.explore_anyway!!.task
            c.answer != null -> "answer" to c.answer!!.task
            c.diagnose != null -> "diagnose" to c.diagnose!!.task
            c.skip != null -> (if (c.skip!!.all_tests == true) "skip_all_tests" else "skip_test") to c.skip!!.task
            c.land_now != null -> "land_now" to c.land_now!!.task
            c.land_now_batch != null -> "land_now_batch" to batchKey(c.land_now_batch!!.batch)
            c.force != null -> "force" to c.force!!.task
            c.unblock != null -> "unblock" to c.unblock!!.task
            c.block != null -> "block" to c.block!!.task
            c.revive != null -> "revive" to c.revive!!.task
            c.defer != null -> "defer" to c.defer!!.task
            c.undefer != null -> "undefer" to c.undefer!!.task
            c.set_task_priority != null -> "set_priority" to c.set_task_priority!!.task
            c.set_placement != null -> "set_placement" to c.set_placement!!.let { p ->
                placementKey(when (p.scope) { "task" -> PlacementScope.Task(p.task); "project" -> PlacementScope.Project(p.project); else -> PlacementScope.Global })
            }
            else -> null
        }
    }
}

/** The pending command for this action on this task, if any. */
fun MonitorModel.pendingCommand(task: Long, action: String): PendingCommand? =
    pending.values.firstOrNull { it.named == null && it.task == task && it.action == action }

/** The pending command for a named target (a provider, device, setting), if any. */
fun MonitorModel.pendingNamed(kind: String, name: String): PendingCommand? {
    val key = PendingCommand.namedKey(kind, name)
    return pending.values.firstOrNull { it.named == key }
}

/** What the control for this named target says while pending ("Resuming…"); null when nothing is pending. */
fun MonitorModel.pendingLabel(kind: String, name: String): String? = pendingNamed(kind, name)?.label

fun MonitorModel.isPending(kind: String, name: String): Boolean = pendingNamed(kind, name) != null

/** The pending label of the raw write to [path], for a control with no name of its own. */
fun MonitorModel.pendingLabelForPath(path: String, method: String = "POST"): String? =
    PendingCommand.describeRaw(method, path)?.let { pendingLabel(it.kind, it.name) }

/** The daemon's refusal (or timeout) of the last command about this named target, shown beside its control. */
fun MonitorModel.namedError(kind: String, name: String): String? = namedErrors[PendingCommand.namedKey(kind, name)]

/** What a control for this action should say instead of its name; null when nothing is pending. */
fun MonitorModel.pendingLabel(task: Long, action: String): String? = pendingCommand(task, action)?.label

/** True while any command about this task is pending: its other controls are disabled too. */
fun MonitorModel.isBusy(task: Long): Boolean = pending.values.any { it.named == null && it.task == task }

/** The daemon's refusal of the last command about this task, shown beside its controls. */
fun MonitorModel.actionError(task: Long): String? = actionErrors[task]

/** What a decision card shows under its options: the local refusal, the served last refusal, then the last result. */
fun MonitorModel.cardRefusal(task: Long, card: DecisionCard): String? =
    actionErrors[task] ?: card.last_refusal?.takeIf { it.isNotEmpty() } ?: lastResult

/** The pending label for option [index] (0-based) of this task's card, while its answer is in flight; null otherwise. */
fun MonitorModel.optionPendingLabel(task: Long, index: Int): String? =
    pendingCommand(task, "answer")?.takeIf { it.answerText == (index + 1).toString() }?.label

/** The pending label for the Other/Send control while an answer is in flight. */
fun MonitorModel.answerPendingLabel(task: Long): String? = pendingLabel(task, "answer")

private fun MonitorModel.showRefusal(task: Long, text: String) {
    if (task and (1L shl 62) != 0L) lastResult = text else actionErrors = actionErrors + (task to text)
}

/** Drops every sent command that has had no answer for [PendingCommand.ANSWER_TIMEOUT_MS], with a message. Accepted and not-sent ones are left. */
internal fun MonitorModel.expireUnanswered(nowMs: Long) {
    val late = pending.values.filter { it.stage == PendingStage.SENDING && nowMs - it.sentMs >= PendingCommand.ANSWER_TIMEOUT_MS }
    if (late.isEmpty()) return
    pending = pending - late.map { it.id }.toSet()
    late.forEach { p -> p.named?.let { namedErrors = namedErrors + (it to PendingCommand.TIMEOUT_MESSAGE) } ?: showRefusal(p.task, PendingCommand.TIMEOUT_MESSAGE) }
}

/** The sidebar's row for a task, so its page can be drawn before masond sends the task view. */
fun MonitorModel.sidebarRow(task: Long): TaskRow? =
    sidebar?.sections?.firstNotNullOfOrNull { s -> s.rows.firstOrNull { it.id == task } }

internal fun MonitorModel.signature(task: Long): String {
    val r = sidebarRow(task) ?: taskDetail?.row?.takeIf { it.id == task } ?: return ""
    return r.state + "|" + r.allowed_actions.joinToString(",") + "|" + r.priority
}

/** Records the command as pending and returns it with its id; null when one for the same control is in flight. */
internal fun MonitorModel.beginPending(c: Command): Command? {
    val (action, task) = (if (c.id.isEmpty()) PendingCommand.describe(c) else null) ?: return beginNamedPending(c)
    pending.values.firstOrNull { it.named == null && it.task == task }?.let {
        showRefusal(task, "Still waiting for ${it.label} on this task")
        return null
    }
    nextActionId += 1
    val id = "act:$action:$task:$nextActionId"
    actionErrors = actionErrors - task
    pending = pending + (id to PendingCommand(id, action, task, System.currentTimeMillis(), baseline = signature(task), answerText = c.answer?.let { if (it.cancel_wait) PendingCommand.DROP_WAIT_TEXT else it.answer } ?: ""))
    return c.copy(id = id)
}

/** Records a command about a named target. The pressed control is disabled, not the model, so a second press is still sent. */
private fun MonitorModel.beginNamedPending(c: Command): Command {
    val n = PendingCommand.describeNamed(c) ?: return c
    val key = n.key
    nextActionId += 1
    val id = c.id.ifEmpty { "act:${n.action}:$key:$nextActionId" }
    namedErrors = namedErrors - key
    val baseline = if (n.kind == PendingCommand.SERVER_KIND) providerServerState(n.name) else ""
    pending = pending + (id to PendingCommand(id, n.action, 0L, System.currentTimeMillis(), baseline = baseline, named = key, expectPaused = n.expectPaused))
    return c.copy(id = id)
}

/** The server state the live view shows for an account, "" when it shows none. */
private fun MonitorModel.providerServerState(name: String): String = providerLive.slot(name).value?.server_state.orEmpty()

/** The account a pending server start or stop is about; null for any other command. */
private fun serverName(p: PendingCommand): String? {
    val prefix = PendingCommand.SERVER_KIND + ":"
    return p.named?.takeIf { it.startsWith(prefix) }?.removePrefix(prefix)
}

/** True when the view now shows what a named command was after. */
private fun MonitorModel.namedShowsChange(p: PendingCommand): Boolean {
    serverName(p)?.let { return providerServerState(it) != p.baseline }
    val want = p.expectPaused ?: return true
    val key = p.named ?: return true
    if (!key.startsWith("provider:")) return true
    val name = key.removePrefix("provider:")
    val card = usage?.providers?.firstOrNull { it.name == name } ?: return false
    return (ProviderAvailability.of(card.availability) == ProviderAvailability.PAUSED) == want
}

internal fun MonitorModel.settle(r: CommandResult) {
    try { settleOne(r) } finally { finishSkipBatch() }
}

private fun MonitorModel.settleOne(r: CommandResult) {
    val p = pending[r.id] ?: return
    p.named?.let { key ->
        if (!r.ok) {
            namedErrors = namedErrors + (key to r.error)
            pending = pending - r.id
            return
        }
        // The live view shows the change; ask now rather than at its next turn.
        if (serverName(p) != null) askProviderLive()
        pending = if (namedShowsChange(p)) pending - r.id else pending + (r.id to p.copy(stage = PendingStage.ACCEPTED))
        return
    }
    pending = when {
        !r.ok -> {
            actionErrors = actionErrors + (p.task to r.error)
            pending - r.id
        }
        p.task != 0L && signature(p.task) != p.baseline -> pending - r.id
        else -> pending + (r.id to p.copy(stage = PendingStage.ACCEPTED))
    }
}

/** A sidebar, task or usage view, or a live answer ([live]), arrived: an accepted command ends when its task changed, or after VIEWS_TO_WAIT views that did not change it. */
internal fun MonitorModel.settleAfterView(usage: Boolean = false, live: Boolean = false) {
    var next = pending
    for ((id, p) in pending) {
        if (p.stage != PendingStage.ACCEPTED || (p.named != null) != usage || (serverName(p) != null) != live) continue
        val seen = p.viewsSeen + 1
        if (p.named != null) {
            next = if (namedShowsChange(p) || seen >= PendingCommand.VIEWS_TO_WAIT) next - id else next + (id to p.copy(viewsSeen = seen))
            continue
        }
        next = if ((p.task != 0L && signature(p.task) != p.baseline) || seen >= PendingCommand.VIEWS_TO_WAIT) next - id
        else next + (id to p.copy(viewsSeen = seen))
    }
    pending = next
}

/** The connection did not take this command: say so beside its control. */
internal fun MonitorModel.markNotSent(id: String) {
    val p = pending[id] ?: return
    val named = p.named
    if (named != null) {
        namedErrors = namedErrors + (named to "Not sent: reconnecting; press again")
        pending = pending - id
    } else pending = pending + (id to p.copy(stage = PendingStage.NOT_SENT))
}

internal fun MonitorModel.markPendingNotSent() {
    // A named control has nothing to wait for: free it and say so beside it.
    pending.values.filter { it.stage == PendingStage.SENDING }.forEach { p ->
        p.named?.let { namedErrors = namedErrors + (it to "Not sent: reconnecting; press again") }
    }
    pending = pending.filterValues { it.named == null || it.stage != PendingStage.SENDING }
        .mapValues { (_, p) -> if (p.stage == PendingStage.SENDING) p.copy(stage = PendingStage.NOT_SENT) else p }
}
