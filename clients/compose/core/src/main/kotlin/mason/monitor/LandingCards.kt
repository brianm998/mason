// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.BatchLine
import mason.v1.LandingView
import mason.v1.FreezeLine
import mason.v1.PlannedGroup
import mason.v1.ProjectLanding
import mason.v1.TaskLanding

/** Plain logic of the Landing page's cards (#1570): order, the idle line, widths, the split and the planned groups. */
object LandingCards {
    data class Layout(val cards: List<ProjectLanding>, val waiting: List<String>)

    fun layout(cards: List<ProjectLanding>): Layout = Layout(ordered(cards), waiting(cards))

    fun queuedCount(c: ProjectLanding): Int = c.items.count { it.status != "in_batch" }

    /** "12 tasks" / "1 task": the batch's size is every task it formed with; an older daemon sends only `members`, then `rows` (the grouped rows). */
    fun batchSizeText(b: BatchLine?, rows: Int = 0): String {
        val n = b?.tasks?.size?.takeIf { it > 0 } ?: b?.members?.size?.takeIf { it > 0 } ?: rows
        return "$n task${if (n == 1) "" else "s"}"
    }

    /** Phases after which a batch is over. */
    private val finished = setOf("landed", "parked", "failed", "abandoned")

    fun isLive(b: BatchLine) = b.running || b.phase !in finished

    /**
     * The batches still going, in the daemon's order (closest to landing first), or from an older daemon
     * (no card line on any of them) lowest number first.
     */
    fun liveBatches(c: ProjectLanding): List<BatchLine> {
        val live = c.batches.filter(::isLive)
        return if (live.all { it.card_text.isEmpty() }) live.sortedBy { it.id } else live
    }

    // ---- batch cards (#4282) ----
    /** The running batches in the order their cards are drawn: the daemon's, or from an older daemon by id (as [liveBatches]). */
    fun runningBatches(batches: List<BatchLine>): List<BatchLine> {
        val running = batches.filter { it.running }
        return if (running.all { it.card_text.isEmpty() }) running.sortedBy { it.id } else running
    }

    /** All that a running batch's small card on the Landing page says. */
    data class BatchCard(
        val id: Long,
        /** "Batch #7". */
        val title: String,
        /** "12 tasks". */
        val tasks: String,
        /** The daemon's card line; from an older daemon its phase or state in words. */
        val line: String,
        /** 0..1; null draws no bar. */
        val progress: Double?,
        /** "ok", "warn" or "stuck". */
        val severity: String,
        /** Why the batch is warned or stuck; empty when it is neither. */
        val reason: String,
    ) {
        /** The tooltip: the whole line and the reason. */
        val hover: String get() = listOf(line, reason).filter { it.isNotEmpty() }.joinToString("\n")
    }

    fun batchCard(b: BatchLine): BatchCard {
        val line = listOf(b.card_text, b.phase_words, b.state_text, b.phase).firstOrNull { it.isNotEmpty() }.orEmpty()
        val warned = b.severity == "stuck" || b.severity == "warn"
        return BatchCard(
            b.id, "Batch #${b.id}", batchSizeText(b), line,
            b.card_progress?.takeIf { it.isFinite() }?.coerceIn(0.0, 1.0), b.severity,
            if (warned) b.severity_reason else "",
        )
    }

    /** Tasks the card lists: those in batches and those waiting. */
    fun taskCount(c: ProjectLanding) = maxOf(c.items.size, c.planned.sumOf { it.tasks.size })

    /** A project with nothing going on is only named on the idle line; a debt or a freeze keeps its own card. */
    fun isIdle(c: ProjectLanding) =
        liveBatches(c).isEmpty() && c.items.isEmpty() && c.planned.isEmpty() && c.debts.isEmpty() && c.freezes.isEmpty()

    /** The lines under a freeze: the fix task's state (or what lifts it), what runs on the base since, the failing run. */
    fun freezeLines(f: FreezeLine): List<String> =
        listOf(f.fix_note, f.lifting, if (f.run_url.isEmpty()) "" else "failing run: ${f.run_url}").filter { it.isNotEmpty() }

    /** Approve is offered when the fix task waits for the owner (proposed or deferred). */
    fun canApproveFix(f: FreezeLine) = f.fix_needs_approval && f.fix_task > 0

    /** Every reason landing is held for the project, as the daemon lists them. */
    fun holdLines(c: ProjectLanding): List<String> = c.holds.filter { it.isNotEmpty() }

    /** Most content first: live batches, then tasks, then debts; equal cards by project name. */
    fun ordered(cards: List<ProjectLanding>): List<ProjectLanding> =
        cards.filterNot(::isIdle).sortedWith(
            compareByDescending<ProjectLanding> { liveBatches(it).size }
                .thenByDescending { taskCount(it) }
                .thenByDescending { it.debts.size }
                .thenBy { it.project },
        )

    /** The idle projects, by name. */
    fun waiting(cards: List<ProjectLanding>): List<String> = cards.filter(::isIdle).map { it.project }.sorted()

    // ---- masond update drain (#2048) ----
    /** The card header's "not forming: held for the masond update (since 18:48)", or null when no drain holds the project. Shown whatever else holds it. */
    fun drainHold(c: ProjectLanding): String? = c.drain_hold.ifEmpty { null }

    /** "develop red at 0123456789: 2 tests (fix #7, #9)" (#3572), or null when nothing is known red. */
    fun developRed(c: ProjectLanding): String? = c.develop_red.ifEmpty { null }

    /** "2 fixed tests being confirmed on develop (#7 17/20, #9 1/20)" (#4728), or null when none is. */
    fun developConfirming(c: ProjectLanding): String? = c.develop_confirming.ifEmpty { null }

    /** "4 flaky tests being fixed on develop (#7, #9)" behind the warning sign (decision 4575), or null when none is. */
    fun developFlaky(c: ProjectLanding): String? = FlakyText.of(c.develop_flaky, 0)?.line

    /** The page line about a drain holding landing, or null when none runs. */
    fun drainLine(v: LandingView): String? = v.drain.ifEmpty { null }

    // ---- width ----
    const val MIN_WIDTH = 280.0
    const val MAX_WIDTH = 1200.0
    /** A card is a bit wider than the left panel. */
    const val WIDER_THAN_PANEL = 1.2

    fun clampWidth(w: Double): Double = if (!w.isFinite()) MIN_WIDTH else w.coerceIn(MIN_WIDTH, MAX_WIDTH)

    fun defaultWidth(panel: Double): Double = clampWidth(panel * WIDER_THAN_PANEL)

    /** The width after dragging an edge by [dx] (right is positive): the right edge moves with the pointer, the left against it. */
    fun dragged(width: Double, dx: Double, leftEdge: Boolean): Double = clampWidth(if (leftEdge) width - dx else width + dx)

    const val WIDTH_KEY_PREFIX = "landing.card.width."
    fun widthKey(project: String) = WIDTH_KEY_PREFIX + project

    // ---- task cards (#2223, the Compose port of #2220) ----
    /** The width of a project card's drag strip, each side. */
    const val EDGE_WIDTH = 8.0

    /** The width a task card gets inside a project card: the card's width less its padding twice. */
    fun innerWidth(cardWidth: Double, padding: Double): Double = maxOf(0.0, cardWidth - 2 * padding)

    /**
     * The task card size a project card's inner width gives: under 260 dp M, 260-339 L, 340-439 XL,
     * 440 and up XXL. Widening the card shows more on each task card; there is no '-' or '+'.
     */
    fun taskCardSize(innerWidth: Double): TaskCardSize = when {
        !innerWidth.isFinite() -> TaskCardSize.M
        innerWidth >= 440 -> TaskCardSize.XXL
        innerWidth >= 340 -> TaskCardSize.XL
        innerWidth >= 260 -> TaskCardSize.L
        else -> TaskCardSize.M
    }

    /**
     * What a landing item's card says: the daemon's row when it sent one, else the item's own key, title
     * and status (in a batch runs, queued waits).
     */
    fun taskContent(i: TaskLanding): TaskCardContent {
        val row = i.row
        val c = if (row != null) TaskCardContent.of(row) else TaskCardContent()
        return c.copy(
            id = if (c.id == 0L) i.task else c.id,
            key = c.key.ifEmpty { i.key.ifEmpty { "#${i.task}" } },
            title = c.title.ifEmpty { i.title },
            project = c.project.ifEmpty { i.project },
            status = if (row != null) c.status else when (i.status) { "in_batch" -> "running"; "finished" -> "done"; else -> "waiting" },
        )
    }

    /** The accessory line under a card: its standing in the batch, or its place in the queue and why. Empty when the item says neither. */
    fun extras(i: TaskLanding): String = LandingSteps.taskExtras(i)

    /** The card's item for a task, or one made from the id alone (a member or planned task the items lack). */
    fun item(c: ProjectLanding, task: Long): TaskLanding =
        c.items.firstOrNull { it.task == task } ?: TaskLanding(task = task, key = "#$task", project = c.project)

    /** The members of a batch, in the batch's order: its member list when it has one, else the items in it. */
    fun members(c: ProjectLanding, b: BatchLine): List<TaskLanding> =
        if (b.members.isNotEmpty()) {
            b.members.map { m -> item(c, m.task).let { if (m.standing.isNotEmpty()) it.copy(standing = m.standing) else it } }
        } else {
            c.items.filter { it.batch == b.id }
        }

    /** Queued tasks in no planned group, in queue order: the queue page's "Queued" list. */
    fun unplanned(c: ProjectLanding): List<TaskLanding> {
        val planned = c.planned.flatMap { it.tasks }.toSet()
        return c.items.filter { it.status != "in_batch" && it.task !in planned }.sortedBy { it.position }
    }

    // ---- split ----
    class Segment(val label: String, val tasks: List<Long>)

    /** What became of the tasks of a batch that split: landed, parked, still being verified. Empty when it has not split. */
    fun split(b: BatchLine): List<Segment> {
        if (b.split_round <= 1 && b.landed.isEmpty() && b.parked.isEmpty() && b.held_back.isEmpty()) return emptyList()
        val done = (b.landed + b.parked + b.held_back).toSet()
        val rest = b.tasks.filter { it !in done }
        return buildList {
            if (b.landed.isNotEmpty()) add(Segment("Landed", b.landed))
            if (b.parked.isNotEmpty()) add(Segment("Parked", b.parked))
            if (b.held_back.isNotEmpty()) add(Segment("Sent back", b.held_back))
            if (rest.isNotEmpty() && b.phase == "promoting") add(Segment("Pushing", rest))
            else if (rest.isNotEmpty()) add(Segment(if (b.split_round > 0) "Verifying (round ${b.split_round})" else "Verifying", rest))
        }
    }

    // ---- planned groups ----
    /** Planned groups in landing order, the first to land first. */
    fun plannedOrdered(c: ProjectLanding): List<PlannedGroup> = c.planned.sortedBy { it.ordinal }

    /** The queue page's heading of a planned group: "Next batch · 2 tasks · full at 2 tasks · lands ~09:10". */
    fun plannedText(g: PlannedGroup, first: Boolean): String = listOf(
        if (first) "Next batch" else "Then",
        tasksWord(g.tasks.size),
        g.ends_text.ifEmpty { g.ends },
        g.lands_text,
    ).filter { it.isNotEmpty() }.joinToString(" · ")

    private fun tasksWord(n: Int) = "$n task${if (n == 1) "" else "s"}"

    // ---- waiting tasks on a project card (#4283) ----
    /** How many planned groups a project card draws. */
    const val PLANNED_CARDS = 2

    /** All that a planned batch's small card says: it has no number or progress yet. */
    data class PlannedCard(
        val ordinal: Int,
        /** "Next batch" or "Then". */
        val heading: String,
        /** "3 tasks". */
        val tasks: String,
        /** When it starts, else when it lands, else why it ends there; empty when none is said. */
        val line: String,
    )

    /** What waits to land, as a project card says it. */
    data class WaitingSummary(
        val planned: List<PlannedCard>,
        /** "+N more tasks waiting" after the planned cards, "N tasks waiting" without any; null when N is 0. */
        val more: String?,
    )

    fun waitingSummary(c: ProjectLanding): WaitingSummary {
        val groups = plannedOrdered(c)
        val planned = groups.take(PLANNED_CARDS).mapIndexed { i, g ->
            val starts = if (g.starts.isEmpty()) "" else "Starts: ${g.starts}"
            PlannedCard(g.ordinal, if (i == 0) "Next batch" else "Then", tasksWord(g.tasks.size),
                listOf(starts, g.lands_text, g.ends_text.ifEmpty { g.ends }).firstOrNull { it.isNotEmpty() }.orEmpty())
        }
        val rest = unplanned(c).size + groups.drop(PLANNED_CARDS).sumOf { it.tasks.size }
        val tasks = if (rest == 1) "task" else "tasks"
        val more = when {
            rest == 0 -> null
            planned.isEmpty() -> "$rest $tasks waiting"
            else -> "+$rest more $tasks waiting"
        }
        return WaitingSummary(planned, more)
    }

    // ---- a project's problems (#4284) ----
    enum class ProblemKind { Drain, DevelopRed, DevelopFlaky, DevelopConfirming, Freeze, Hold, Settings }

    /**
     * One thing wrong (or being confirmed) with a project: its card says it on one line, cut where it
     * does not fit, and its queue page says all of it. [key] is stable within one card.
     */
    data class Problem(val kind: ProblemKind, val key: String, val full: String) {
        /** The card's line: the whole text with its line breaks taken out. */
        val line: String get() = full.lines().filter { it.isNotEmpty() }.joinToString(" · ")
        /** Drawn in the attention colour; a confirmation is only news and flaky tests are a warning. */
        val attention: Boolean get() = kind != ProblemKind.DevelopConfirming && !warning
        /** Drawn in the warning colour; its text starts with the warning sign. */
        val warning: Boolean get() = kind == ProblemKind.DevelopFlaky
    }

    /** The project's problems, in the order they are drawn. A hold that only repeats a freeze is left out. */
    fun problems(c: ProjectLanding): List<Problem> = buildList {
        fun add(kind: ProblemKind, full: String?, n: Int = 0) {
            if (full != null) add(Problem(kind, "$kind:$n", full))
        }
        add(ProblemKind.Drain, drainHold(c))
        add(ProblemKind.DevelopRed, developRed(c))
        add(ProblemKind.DevelopFlaky, developFlaky(c))
        add(ProblemKind.DevelopConfirming, developConfirming(c))
        c.freezes.forEachIndexed { n, f ->
            add(ProblemKind.Freeze, (listOf("Frozen: ${f.reason}") + freezeLines(f)).joinToString("\n"), n)
        }
        val frozen = c.freezes.map { "frozen: ${it.reason}" }.toSet()
        holdLines(c).filter { it !in frozen }.forEachIndexed { n, h -> add(ProblemKind.Hold, "Held: $h", n) }
        add(ProblemKind.Settings, c.mode_error.ifEmpty { null }?.let { "Landing settings: $it" })
    }

    /** The landing settings in words, for the top of the queue page; null for the defaults. */
    fun settingsText(c: ProjectLanding): String? = c.mode.takeIf { it.isNotEmpty() && it != "default" }

    /** "1 debt" / "3 debts": the card's link to the debts page; null without debts. */
    fun debtsLink(c: ProjectLanding): String? =
        c.debts.size.takeIf { it > 0 }?.let { "$it debt${if (it == 1) "" else "s"}" }

    /** "Idle: disk_free, djukebox": the line under the cards; null when no project is idle. */
    fun idleLine(names: List<String>): String? = if (names.isEmpty()) null else "Idle: " + names.joinToString(", ")

    // ---- badges (#2960, the Compose side of #2959) ----
    /** The chips and lines a batch or planned group adds; empty from an older daemon. */
    data class Badges(val chips: List<String>, val lines: List<String>) {
        val isEmpty get() = chips.isEmpty() && lines.isEmpty()
    }

    private fun chips(rank: String, priority: String, lane: String, laneText: String): List<String> = buildList {
        if (rank.isNotEmpty()) add(rank)
        // The priority is a word, never colour alone; skip it when the rank text already says it.
        if (priority.isNotEmpty() && !rank.contains(priority)) add("$priority priority")
        if (lane == "clients" || laneText == "client-only") add("client-only")
    }

    fun plannedBadges(g: PlannedGroup): Badges = Badges(
        chips(g.rank_text, g.priority, g.lane, g.lane_text),
        g.kept_apart.map { it.text }.filter { it.isNotEmpty() } + listOfNotNull(g.waits_on?.text?.takeIf { it.isNotEmpty() }?.let { "waits on: $it" }),
    )

    /** A running batch lists the queued tasks it keeps out ("keeps out: ...") and what it waits on. */
    fun batchBadges(b: BatchLine): Badges {
        val out = b.kept_apart.map { it.text }.filter { it.isNotEmpty() }
        return Badges(
            chips(b.rank_text, b.priority, b.lane, b.lane_text),
            (if (out.isEmpty()) emptyList() else listOf("keeps out: " + out.joinToString("; "))) +
                listOfNotNull(b.waits_on?.text?.takeIf { it.isNotEmpty() }?.let { "waits on: $it" }),
        )
    }

    // ---- the pages the buttons open (#1572); see [LandingPages] ----
    fun batchRoute(batch: Long) = LandingPages.batchRoute(batch)
    fun historyRoute(project: String) = LandingPages.historyRoute(project)
    fun debtRoute(project: String) = LandingPages.debtRoute(project)
    fun queueRoute(project: String) = LandingPages.queueRoute(project)
}
