// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.BatchLine
import mason.v1.LandingView
import mason.v1.FreezeLine
import mason.v1.PlannedGroup
import mason.v1.ProjectLanding

/** Plain logic of the Landing page's cards (#1570): order, the Waiting card, widths, the split and the planned groups. */
object LandingCards {
    /** Phases after which a batch is over. */
    private val finished = setOf("landed", "parked", "failed", "abandoned")

    fun isLive(b: BatchLine) = b.running || b.phase !in finished

    /** The batches still going, lowest number first. */
    fun liveBatches(c: ProjectLanding): List<BatchLine> = c.batches.filter(::isLive).sortedBy { it.id }

    /** The batch the card shows as current: the oldest live one. */
    fun current(c: ProjectLanding): BatchLine? = liveBatches(c).firstOrNull()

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

    fun widthKey(project: String) = "landing.card.width.$project"

    // ---- split ----
    class Segment(val label: String, val tasks: List<Long>)

    /** What became of the tasks of a batch that split: landed, parked, still being verified. Empty when it has not split. */
    fun split(b: BatchLine): List<Segment> {
        if (b.split_round == 0 && b.landed.isEmpty() && b.parked.isEmpty()) return emptyList()
        val done = (b.landed + b.parked).toSet()
        val rest = b.tasks.filter { it !in done }
        return buildList {
            if (b.landed.isNotEmpty()) add(Segment("Landed", b.landed))
            if (b.parked.isNotEmpty()) add(Segment("Parked", b.parked))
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
        if (first && g.starts.isNotEmpty()) parts += "starts ${g.starts}"
        return parts.joinToString(" · ")
    }

    fun debtLine(count: Int) = "$count unresolved debt${if (count == 1) "" else "s"}"

    // ---- the pages the buttons open (#1572); see [LandingPages] ----
    fun batchRoute(batch: Long) = LandingPages.batchRoute(batch)
    fun historyRoute(project: String) = LandingPages.historyRoute(project)
    fun debtRoute(project: String) = LandingPages.debtRoute(project)
}
