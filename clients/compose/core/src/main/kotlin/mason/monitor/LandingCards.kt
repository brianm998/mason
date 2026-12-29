// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.BatchLine
import mason.v1.LandingView
import mason.v1.FreezeLine
import mason.v1.PlannedGroup
import mason.v1.ProjectLanding
import mason.v1.TaskLanding

/** Plain logic of the Landing page's cards (#1570): order, the Waiting card, widths, the split and the planned groups. */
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

    /** The batches still going, lowest number first. */
    fun liveBatches(c: ProjectLanding): List<BatchLine> = c.batches.filter(::isLive).sortedBy { it.id }

    /** Tasks the card lists: those in batches and those waiting. */
    fun taskCount(c: ProjectLanding) = maxOf(c.items.size, c.planned.sumOf { it.tasks.size })

    /** A project with nothing going on goes to the Waiting card; a debt or a freeze keeps its own card. */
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

    /** The projects of the Waiting card, by name. */
    fun waiting(cards: List<ProjectLanding>): List<String> = cards.filter(::isIdle).map { it.project }.sorted()

    // ---- masond update drain (#2048) ----
    /** The card header's "not forming: held for the masond update (since 18:48)", or null when no drain holds the project. Shown whatever else holds it. */
    fun drainHold(c: ProjectLanding): String? = c.drain_hold.ifEmpty { null }

    /** "develop red at 0123456789: 2 tests (fix #7, #9)" (#3572), or null when nothing is known red. */
    fun developRed(c: ProjectLanding): String? = c.develop_red.ifEmpty { null }

    /** "2 fixed tests being confirmed on develop (#7 17/20, #9 1/20)" (#4728), or null when none is. */
    fun developConfirming(c: ProjectLanding): String? = c.develop_confirming.ifEmpty { null }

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

    /** Queued tasks in no planned group, in queue order: the card's "Queued" list. */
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

    fun plannedText(g: PlannedGroup, first: Boolean): String {
        val tasks = g.tasks.joinToString(" ") { "#$it" }
        val parts = mutableListOf(if (first) "Next: $tasks" else "Then: $tasks")
        if (g.ends_text.isNotEmpty()) parts += g.ends_text
        if (g.lands_text.isNotEmpty()) parts += g.lands_text
        if (first && g.starts.isNotEmpty()) parts += "starts ${g.starts}"
        return parts.joinToString(" · ")
    }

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

    fun debtLine(count: Int) = "$count unresolved debt${if (count == 1) "" else "s"}"

    // ---- the pages the buttons open (#1572); see [LandingPages] ----
    fun batchRoute(batch: Long) = LandingPages.batchRoute(batch)
    fun historyRoute(project: String) = LandingPages.historyRoute(project)
    fun debtRoute(project: String) = LandingPages.debtRoute(project)
}
