// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.BatchCi
import mason.v1.BatchDetail
import mason.v1.BatchHistory
import mason.v1.BatchHistoryLine
import mason.v1.BatchLine
import mason.v1.BatchSuiteProgress
import mason.v1.CommandResult
import mason.v1.DebtLine
import mason.v1.DebtList
import mason.v1.FixLive
import mason.v1.FixResult
import mason.v1.ResolverRunDetail
import mason.v1.RungDetail
import mason.v1.SplitNode
import mason.v1.TaskLanding
import java.net.URLEncoder

/** One thing the Landing detail pages are about, read from a [Page.Section] name. */
sealed class LandingRoute {
    data class Batch(val id: Long) : LandingRoute()
    data class History(val project: String) : LandingRoute()
    data class Debts(val project: String) : LandingRoute()
    data class Queue(val project: String) : LandingRoute()
}

/** Plain logic of the batch view, the batch history and the debt page (#1572). */
object LandingPages {
    const val PAGE_SIZE = 20

    // Routes keep the `Page.Section` shape, so the phone's exhaustive `when`s are untouched.
    fun batchRoute(batch: Long) = Page.Section("landing-batch:$batch")
    fun historyRoute(project: String) = Page.Section("landing-history:$project")
    fun debtRoute(project: String) = Page.Section("landing-debts:$project")
    fun queueRoute(project: String) = Page.Section("landing-queue:$project")

    fun route(section: String): LandingRoute? {
        val (kind, arg) = section.split(':', limit = 2).let { it[0] to it.getOrNull(1) }
        if (arg == null) return null
        return when (kind) {
            "landing-batch" -> arg.toLongOrNull()?.let { LandingRoute.Batch(it) }
            "landing-history" -> LandingRoute.History(arg)
            "landing-debts" -> LandingRoute.Debts(arg)
            "landing-queue" -> LandingRoute.Queue(arg)
            else -> null
        }
    }

    fun title(section: String): String = when (val r = route(section)) {
        is LandingRoute.Batch -> "Batch #${r.id}"
        is LandingRoute.History -> "Landing history: ${r.project}"
        is LandingRoute.Debts -> "Debts: ${r.project}"
        is LandingRoute.Queue -> "Landing queue: ${r.project}"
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
        d.waiting_on.takeIf { it.isNotEmpty() }?.let { "Waiting for $it for ${cardDuration(d.waiting_ms)}" }

    /** "17 min", "45 s": the batch page's times, as the Swift page writes them. */
    fun cardDuration(ms: Long): String = if (ms >= 60_000) "${ms / 60_000} min" else "${ms / 1000} s"

    /** The line in place of the step strip for a batch without steps (an older daemon). */
    fun timingText(b: BatchLine): String {
        val t = "In this phase ${cardDuration(b.phase_ms)}"
        return if (b.typical_ms > 0) "$t (usually ~${maxOf(1L, b.typical_ms / 60_000)} min)" else t
    }

    // ---- batch page layout (#4281, #4285) ----

    /** The page's sections, in the order they are read. */
    enum class BatchSection { Header, Steps, Happening, Tasks, RedTests, Repairs, StepTimes, SuiteRuns, Split, Why, Links }

    /** The sections that have something to say, in order. */
    fun batchSections(d: BatchDetail): List<BatchSection> {
        val b = d.batch ?: BatchLine()
        return BatchSection.entries.filter { s ->
            when (s) {
                BatchSection.Header -> true
                BatchSection.Steps -> b.running
                BatchSection.Happening -> b.running && (b.suites.isNotEmpty() || happeningLines(d).isNotEmpty())
                BatchSection.Tasks -> d.members.isNotEmpty() || b.tasks.isNotEmpty()
                BatchSection.RedTests -> d.red_tests.isNotEmpty()
                BatchSection.Repairs -> d.fix_live != null || d.fix_results.isNotEmpty() || d.rungs.isNotEmpty()
                BatchSection.StepTimes -> d.steps.isNotEmpty()
                BatchSection.SuiteRuns -> d.suite_runs.isNotEmpty()
                BatchSection.Split -> d.splits.isNotEmpty()
                BatchSection.Why -> !whyBadges(b).isEmpty || ConflictPlan.batchLines(b).isNotEmpty() || d.resolver_runs.isNotEmpty()
                BatchSection.Links -> b.ci?.workflows?.isNotEmpty() == true || githubLinks(d).isNotEmpty() ||
                    noteText(d).isNotEmpty() || d.base_tip.isNotEmpty() || d.head.isNotEmpty()
            }
        }
    }

    /** The narrowest page, in dp, that puts two columns side by side. */
    const val BATCH_PAGE_WIDE_DP = 800.0

    /** Never on a phone ([compact]). */
    fun isWideBatchPage(width: Double, compact: Boolean = false) = !compact && width >= BATCH_PAGE_WIDE_DP

    /** One column has everything in [left] and an empty [right]. */
    data class BatchColumns(val left: List<BatchSection>, val right: List<BatchSection>)

    /**
     * The columns under the header and steps: what is going on beside the record. One column when
     * narrow or when either side has nothing.
     */
    fun batchColumns(sections: List<BatchSection>, wide: Boolean): BatchColumns {
        val left = sections.filter { it >= BatchSection.Happening && it <= BatchSection.Repairs }
        val right = sections.filter { it >= BatchSection.StepTimes }
        return if (wide && left.isNotEmpty() && right.isNotEmpty()) BatchColumns(left, right) else BatchColumns(left + right, emptyList())
    }

    data class BatchHeader(
        val title: String,
        /** The daemon's card line; an older daemon's state in words. */
        val text: String,
        /** 0..1; null draws no bar. */
        val progress: Double?,
        val eta: String,
        /** "stuck: …" / "warn: …", empty when the batch is neither. */
        val reason: String,
    )

    fun batchHeader(d: BatchDetail): BatchHeader {
        val b = d.batch ?: BatchLine()
        val older = b.card_text.isEmpty()
        val text = if (older) b.state_text.ifEmpty { b.phase } else b.card_text
        val progress = b.card_progress?.takeIf { !older && it.isFinite() }?.coerceIn(0.0, 1.0)
        val warned = (b.severity == "stuck" || b.severity == "warn") && b.severity_reason.isNotEmpty()
        val title = listOf("Batch #${b.id}", b.project, LandingCards.batchSizeText(b, d.members.size))
            .filter { it.isNotEmpty() }.joinToString(" · ")
        return BatchHeader(title, text, progress, b.eta_text, if (warned) "${b.severity}: ${b.severity_reason}" else "")
    }

    /** The lines of "Happening now" under the suites in flight: the wait, the round and the silence. */
    fun happeningLines(d: BatchDetail): List<String> {
        val b = d.batch ?: BatchLine()
        return buildList {
            waitText(d)?.let { add(it) }
            if (b.verify_round > 0) add(if (b.round_limit > 0) "Round ${b.verify_round} of at most ${b.round_limit}" else "Round ${b.verify_round}")
            if (b.last_progress_ms > 0) add("Nothing reported for ${cardDuration(b.last_progress_ms)}")
        }
    }

    /** "cargo-workspace on GitHub · step 4 of 7 (cargo test) · 1212 of ~3635 tests". */
    fun suiteText(s: BatchSuiteProgress): String = buildList {
        add("${s.name} on ${s.place}")
        if (s.activity.isNotEmpty()) add(s.activity)
        if (s.done > 0) add(if (s.total == 0L) "${s.done} tests" else "${s.done} of ${if (s.total_expected) "~" else ""}${s.total} tests")
    }.joinToString(" · ")

    /** Each CI workflow's jobs, or "queued for a runner" while none has started. */
    fun ciText(ci: BatchCi): String {
        val parts = ci.workflows.map { w ->
            val total = w.queued + w.running + w.passed + w.failed
            if (w.running + w.passed + w.failed == 0) {
                "${w.workflow}: queued for a runner"
            } else {
                "${w.workflow}: $total jobs · ${w.queued} queued · ${w.running} running · ${w.passed} passed" +
                    if (w.failed > 0) " · ${w.failed} failed" else ""
            }
        }
        return "CI: " + (if (parts.isEmpty()) "queued for a runner" else parts.joinToString("; "))
    }

    private val stepOf = Regex("^step (\\d+) of (\\d+)")
    private val cratesOf = Regex(", (\\d+) of (\\d+) crates")

    /**
     * How far a suite's "step K of N (name)" activity has got, 0..1: the steps before K are done, and
     * "A of B crates" says how much of step K is. Null for any other activity ("running").
     */
    fun stepFraction(activity: String): Double? {
        val m = stepOf.find(activity) ?: return null
        val k = m.groupValues[1].toDouble()
        val n = m.groupValues[2].toDouble()
        if (n <= 0.0 || k < 1.0 || k > n) return null
        val u = cratesOf.find(activity)
        val inner = if (u != null && u.groupValues[2].toDouble() > 0.0) {
            minOf(u.groupValues[1].toDouble() / u.groupValues[2].toDouble(), 1.0)
        } else 0.0
        return (k - 1 + inner) / n
    }

    // ---- batch page tasks ----

    /** [label] is empty before a split; [kind] is "landed", "parked", "held", "verifying", "pushing" or empty. */
    data class BatchTaskGroup(val label: String, val kind: String, val items: List<TaskLanding>)

    /**
     * The batch's tasks as Landing page cards, grouped once the batch has split. [landing] are the
     * project's items in the landing view; a task that is not in this batch there (a finished batch)
     * gets an item of its number, title and standing.
     */
    fun batchTasks(d: BatchDetail, landing: List<TaskLanding>): List<BatchTaskGroup> {
        val b = d.batch ?: BatchLine()
        val all = b.tasks.ifEmpty { d.members.map { it.task } }
        fun item(task: Long): TaskLanding {
            val member = d.members.firstOrNull { it.task == task }
            val standing = member?.standing ?: b.members.firstOrNull { it.task == task }?.standing.orEmpty()
            val live = if (b.running) landing.firstOrNull { it.task == task && it.batch == b.id && it.status == "in_batch" } else null
            if (live != null) return if (standing.isNotEmpty()) live.copy(standing = standing) else live
            return TaskLanding(
                task = task, key = "#$task", project = b.project, title = member?.title.orEmpty(), batch = b.id,
                standing = standing, status = if (b.running) "in_batch" else "finished",
            )
        }
        val split = LandingCards.split(b)
        if (split.isEmpty()) return if (all.isEmpty()) emptyList() else listOf(BatchTaskGroup("", "", all.map(::item)))
        return split.map { s ->
            val kind = when (s.label) {
                "Landed" -> "landed"
                "Parked" -> "parked"
                "Sent back" -> "held"
                "Pushing" -> "pushing"
                else -> "verifying"
            }
            val over = !b.running && (kind == "verifying" || kind == "pushing")
            val label = when {
                over -> "Not landed"
                kind == "verifying" -> "Still ${s.label.replaceFirstChar { it.lowercase() }}"
                else -> s.label
            }
            BatchTaskGroup(label, kind, s.tasks.map(::item))
        }
    }

    // ---- batch page repairs, conflicts and links ----

    /** The repair running now: what, for how long, how many turns, and what it is doing. */
    fun liveRepairLines(f: FixLive): List<String> {
        val kind = f.kind.ifEmpty { "repair session" }.replaceFirstChar { it.uppercase() }
        var head = "$kind running for ${cardDuration(f.elapsed_ms)}"
        if (f.turns > 0) head += ", ${f.turns} turn${if (f.turns == 1) "" else "s"}"
        return listOfNotNull(head, f.last_tool.takeIf { it.isNotEmpty() }?.let { "Now $it" })
    }

    /** A finished repair: round, attempt and outcome, the files it changed, its summary. */
    fun repairLines(r: FixResult): List<String> = listOfNotNull(
        "Repair, round ${r.round}, attempt ${r.attempt}: ${r.outcome.ifEmpty { "no outcome" }}",
        if (r.files.isEmpty()) null else "Files: ${r.files.joinToString(", ")}",
        r.summary.ifEmpty { null },
    )

    /** "Round 1, bisect (#1 #2): red". */
    fun rungText(r: RungDetail): String {
        val name = when (r.name) {
            "rerun-failed" -> "rerun of the failed tests"
            "fix-base" -> "check of the base"
            "fix-forward" -> "repair"
            else -> r.name
        }
        val members = if (r.members.isEmpty()) "" else " (" + r.members.joinToString(" ") { "#$it" } + ")"
        val verdict = when (r.verdict) { "" -> "no verdict yet"; "warn" -> "warning"; else -> r.verdict }
        return "Round ${r.round}, $name$members: $verdict"
    }

    /** "Conflict resolver on #12: resolved, a.rs, b.rs, 3 min". */
    fun resolverText(r: ResolverRunDetail): String {
        val parts = listOf(r.outcome.ifEmpty { "no outcome" }) + r.files + cardDuration(r.ms)
        return "Conflict resolver on #${r.task}: " + parts.joinToString(", ") + if (r.parallel) " (in parallel)" else ""
    }

    /** "Why these tasks": priority and client-only chips, the daemon's rank words, one line per reason. */
    data class WhyBadges(val chips: List<String>, val rankText: String, val lines: List<String>) {
        val isEmpty get() = chips.isEmpty() && rankText.isEmpty() && lines.isEmpty()
    }

    fun whyBadges(b: BatchLine) = WhyBadges(
        listOfNotNull(b.priority.ifEmpty { null }, if (b.lane == "clients") "client-only" else null),
        b.rank_text,
        b.kept_apart.map { it.text }.filter { it.isNotEmpty() }.map { "keeps out: $it" } +
            listOfNotNull(b.waits_on?.text?.takeIf { it.isNotEmpty() }?.let { "waits on: $it" }),
    )

    /** The live GitHub links the detail lists, else the batch line's; the pull request once. */
    fun githubLinks(d: BatchDetail): List<GithubLink> {
        val b = d.batch ?: BatchLine()
        val out = GithubLinks.all(d.github_links).ifEmpty { GithubLinks.batch(b) }
        val pr = GithubLinks.pullRequest(b)
        return if (pr != null && out.none { it.url == pr.url }) out + pr else out
    }

    fun noteText(d: BatchDetail): String = d.note.ifEmpty { d.batch?.note.orEmpty() }

    class SplitRow(val index: Int, val depth: Int, val node: SplitNode, val text: String)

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
            out += SplitRow(i, depth, splits[i], splitText(splits[i], half = depth > 0))
            children[i].orEmpty().forEach { walk(it, depth + 1) }
        }
        children[-1].orEmpty().forEach { walk(it, 0) }
        return out
    }

    /** "Round 1: #1 #2 #3 #4, red: lint failed" / "Round 2 (half): #1 #2, green". */
    fun splitText(s: SplitNode, half: Boolean): String {
        val tasks = s.tasks.joinToString(" ") { "#$it" }
        val result = if (s.red) "red" else "green"
        return "Round ${s.round}${if (half) " (half)" else ""}: $tasks, $result" + if (s.why.isNotEmpty()) ": ${s.why}" else ""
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
