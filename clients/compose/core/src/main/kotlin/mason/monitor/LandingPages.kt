// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.BatchDetail
import mason.v1.BatchHistory
import mason.v1.BatchHistoryLine
import mason.v1.BatchLine
import mason.v1.CommandResult
import mason.v1.DebtLine
import mason.v1.DebtList
import mason.v1.SplitNode
import java.net.URLEncoder

/** One thing the Landing detail pages are about, read from a [Page.Section] name. */
sealed class LandingRoute {
    data class Batch(val id: Long) : LandingRoute()
    data class History(val project: String) : LandingRoute()
    data class Debts(val project: String) : LandingRoute()
}

/** Plain logic of the batch view, the batch history and the debt page (#1572). */
object LandingPages {
    const val PAGE_SIZE = 20

    // Routes keep the `Page.Section` shape, so the phone's exhaustive `when`s are untouched.
    fun batchRoute(batch: Long) = Page.Section("landing-batch:$batch")
    fun historyRoute(project: String) = Page.Section("landing-history:$project")
    fun debtRoute(project: String) = Page.Section("landing-debts:$project")

    fun route(section: String): LandingRoute? {
        val (kind, arg) = section.split(':', limit = 2).let { it[0] to it.getOrNull(1) }
        if (arg == null) return null
        return when (kind) {
            "landing-batch" -> arg.toLongOrNull()?.let { LandingRoute.Batch(it) }
            "landing-history" -> LandingRoute.History(arg)
            "landing-debts" -> LandingRoute.Debts(arg)
            else -> null
        }
    }

    fun title(section: String): String = when (val r = route(section)) {
        is LandingRoute.Batch -> "Batch #${r.id}"
        is LandingRoute.History -> "Landing history: ${r.project}"
        is LandingRoute.Debts -> "Debts: ${r.project}"
        null -> section
    }

    private fun enc(s: String) = URLEncoder.encode(s, "UTF-8")
    fun historyPath(project: String, before: Long, limit: Int = PAGE_SIZE) =
        "/batches?project=${enc(project)}&before=$before&limit=$limit"
    fun debtsPath(project: String) = "/debts?unresolved=1&project=${enc(project)}"

    // ---- batch view ----

    /** "in this phase 12 min, typical 8 min": the phase time against the project's median. */
    fun phaseText(b: BatchLine): String {
        val phase = b.phase_words.ifEmpty { b.phase }
        val t = "$phase for ${Format.duration(b.phase_ms)}"
        return if (b.typical_ms > 0) "$t (typical ${Format.duration(b.typical_ms)})" else "$t (no typical time yet)"
    }

    /** "lands ~07:25 if green, +~40 min per red round" (#3010); null while the daemon has no estimate. */
    fun etaText(b: BatchLine): String? = b.eta_text.takeIf { it.isNotEmpty() }

    /** What the batch waits for and how long; null when it waits for nothing. */
    fun waitText(d: BatchDetail): String? =
        d.waiting_on.takeIf { it.isNotEmpty() }?.let { "Waiting for $it for ${Format.duration(d.waiting_ms)}" }

    fun memberText(task: Long, title: String, standing: String): String =
        "#$task ${title.ifEmpty { "(no title)" }}${if (standing.isNotEmpty()) " — $standing" else ""}"

    /** The tasks of a batch with titles and standing from the detail; the batch's own list when the detail has none. */
    fun members(d: BatchDetail): List<String> =
        if (d.members.isNotEmpty()) d.members.map { memberText(it.task, it.title, it.standing) }
        else d.batch?.members.orEmpty().map { memberText(it.task, "", it.standing) }

    class SplitRow(val depth: Int, val node: SplitNode, val text: String)

    /**
     * The split search as an indented tree, children under their parent in the order the daemon
     * gave them. A node whose parent is -1, missing or itself (or in a loop) is a top node.
     */
    fun splitTree(splits: List<SplitNode>): List<SplitRow> {
        val n = splits.size
        val parentOf = IntArray(n) { i ->
            val p = splits[i].parent
            if (p in 0 until n && p != i) p else -1
        }
        // Break loops: a node that reaches itself through its parents becomes a top node.
        for (i in 0 until n) {
            var cur = i
            var steps = 0
            while (cur >= 0 && steps <= n) { cur = parentOf[cur]; steps++ }
            if (cur >= 0) parentOf[i] = -1
        }
        val children = (0 until n).groupBy { parentOf[it] }
        val out = mutableListOf<SplitRow>()
        fun walk(i: Int, depth: Int) {
            out += SplitRow(depth, splits[i], splitText(splits[i]))
            children[i].orEmpty().forEach { walk(it, depth + 1) }
        }
        children[-1].orEmpty().forEach { walk(it, 0) }
        return out
    }

    fun splitText(s: SplitNode): String {
        val tasks = s.tasks.joinToString(" ") { "#$it" }
        val result = if (s.red) "red" else "green"
        return "Round ${s.round}: $tasks — $result" + if (s.why.isNotEmpty()) " (${s.why})" else ""
    }

    // ---- history ----

    fun historyRowText(h: BatchHistoryLine, nowMs: Long): String {
        val n = "${h.task_count} task${if (h.task_count == 1) "" else "s"}"
        val outcome = if (h.finished) h.phase else "${h.phase} (running)"
        val counts = buildList {
            if (h.landed_count > 0) add("${h.landed_count} landed")
            if (h.parked_count > 0) add("${h.parked_count} parked")
        }
        val end = if (h.finished_ms > 0) h.finished_ms else nowMs
        val took = if (h.started_ms > 0 && end >= h.started_ms) "took ${Format.duration(end - h.started_ms)}" else ""
        return (listOf("Batch #${h.id}", outcome, n) + counts + listOfNotNull(took.ifEmpty { null })).joinToString(" · ")
    }

    // ---- debts ----

    /** One line of the debt list: id, task, scope, reason, age, state and whether it was ever serviced. */
    fun debtRowText(x: DebtLine, nowMs: Long): String {
        val age = if (x.created_ms > 0 && nowMs >= x.created_ms) "${Format.duration(nowMs - x.created_ms)} old" else "age unknown"
        val state = x.state.ifEmpty { "owed" } + if (x.state_why.isNotEmpty()) ": ${x.state_why}" else ""
        return "#${x.id} task #${x.task} ${x.scope}: ${x.reason.ifEmpty { "no reason given" }} · $age · $state · ${serviced(x, nowMs)}"
    }

    /** "never tried", or "tried 2 times, last red 5 min ago". */
    fun serviced(x: DebtLine, nowMs: Long): String {
        if (x.attempts == 0 && x.last_attempt_ms == 0L) return "never tried"
        val n = "tried ${x.attempts} time${if (x.attempts == 1) "" else "s"}"
        val last = x.last_result.ifEmpty { "no result" }
        val ago = if (x.last_attempt_ms > 0 && nowMs >= x.last_attempt_ms) " ${Format.duration(nowMs - x.last_attempt_ms)} ago" else ""
        return "$n, last $last$ago"
    }

    /** Unresolved debts only, oldest first; paid and waived ones are dropped even if sent. */
    fun unresolved(l: DebtList?): List<DebtLine> =
        l?.debts.orEmpty().filter { it.status.isEmpty() || it.status == "open" }.sortedWith(compareBy({ it.created_ms }, { it.id }))

    class DebtActions(val pay: Boolean, val waive: Boolean)

    /** Pay now is for a device that can act; Waive only for the owner on one that can act. */
    fun debtActions(owner: Boolean, readOnly: Boolean) = DebtActions(pay = owner && !readOnly, waive = owner && !readOnly)

    /** What the debt list says after "Pay now": the daemon queues the payment and answers at once. */
    fun payNotice(json: String): String {
        val v = Codec.json(json) ?: return "Asked to pay."
        val detail = v["detail"] as? String ?: ""
        if (v["queued"] == true) {
            if (v["running"] == true) return "Queued: being paid now."
            return "Queued: ${(v["ahead"] as? Number)?.toLong() ?: 0} ahead."
        }
        return if (v["paid"] == true) "Paid. $detail".trim() else "Not paid: $detail".trim()
    }

    fun waiveReasonOk(reason: String) = reason.isNotBlank()
    fun waiveConfirmText(x: DebtLine) = "Waive debt #${x.id} (${x.scope} for task #${x.task})? It is written off and never listed again."
}

/** A project's batch history as it is loaded page by page, newest first. */
data class HistoryPages(
    val project: String = "",
    val rows: List<BatchHistoryLine> = emptyList(),
    /** Pass as `before` for the next page; 0 when there is no more. */
    val nextBefore: Long = 0,
    val loaded: Boolean = false,
) {
    val hasMore get() = nextBefore > 0

    /** The first page replaces what was shown; later pages are added, a batch seen twice once. */
    fun with(h: BatchHistory, append: Boolean): HistoryPages {
        val base = if (append && project == h.project) rows else emptyList()
        val seen = base.map { it.id }.toSet()
        val merged = (base + h.batches.filter { it.id !in seen }).sortedByDescending { it.id }
        return HistoryPages(h.project, merged, h.next_before, true)
    }
}

/** Requests and answers of the three pages. */
object LandingPageData {
    fun onResult(m: MonitorModel, r: CommandResult) {
        when {
            r.id.startsWith("batch-detail:") -> {
                if (r.ok) {
                    val d = Codec.message(r.json, BatchDetail::class.java)
                    if (d != null) { m.batchDetail = d; m.batchError = null } else m.batchError = "The daemon sent a batch this monitor could not read."
                } else { m.batchDetail = null; m.batchError = r.error }
            }
            r.id.startsWith("batch-history:") -> {
                if (r.ok) {
                    val h = Codec.message(r.json, BatchHistory::class.java)
                    if (h != null) { m.batchHistory = m.batchHistory.with(h, append = r.id.endsWith(":more")); m.historyError = null }
                    else m.historyError = "The daemon sent a history this monitor could not read."
                } else m.historyError = r.error
            }
            r.id.startsWith("debt-list:") -> {
                if (r.ok) {
                    val l = Codec.message(r.json, DebtList::class.java)
                    if (l != null) { m.debtList = l; m.debtError = null } else m.debtError = "The daemon sent debts this monitor could not read."
                } else m.debtError = r.error
            }
            r.id.startsWith("debt-pay:") -> {
                m.debtNotice = if (!r.ok) r.error else LandingPages.payNotice(r.json)
                m.loadDebts(m.debtProject)
            }
            r.id.startsWith("debt-waive:") -> {
                val id = r.id.removePrefix("debt-waive:")
                if (r.ok) { m.debtNotice = "Debt #$id waived."; m.loadDebts(m.debtProject) }
                else m.debtNotice = r.error
            }
        }
    }
}

fun MonitorModel.loadBatch(id: Long) = raw("GET", "/batches/$id", id = "batch-detail:$id")

/** The first page of [project]'s history, or the page after what is shown when [more]. */
fun MonitorModel.loadHistory(project: String, more: Boolean = false) {
    val before = if (more && batchHistory.project == project) batchHistory.nextBefore else 0L
    raw("GET", LandingPages.historyPath(project, before), id = "batch-history:$project" + if (more) ":more" else "")
}

fun MonitorModel.loadDebts(project: String) {
    debtProject = project
    raw("GET", LandingPages.debtsPath(project), id = "debt-list:$project")
}

fun MonitorModel.payDebt(id: Long) = raw("POST", "/debts/$id/run", id = "debt-pay:$id", json = "{}")

/** Waive needs a reason; an empty one is refused here as the daemon refuses it. */
fun MonitorModel.waiveDebt(id: Long, reason: String) {
    if (!LandingPages.waiveReasonOk(reason)) { debtNotice = "A waiver needs a reason."; return }
    raw("POST", "/debts/$id/waive", id = "debt-waive:$id", json = EditorJson.text(mapOf("reason" to reason.trim())))
}
