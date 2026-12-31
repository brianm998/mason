// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.ProjectLanding
import mason.v1.TaskLanding

/**
 * The bounded preview of the Landing page shown on Home. The desktop's Home draws [Project.problems],
 * [Project.batches], the two counts and [idleLine] (#4288); the Android phone's draws the lines and task
 * rows ([Project.batchSummaries], [Project.batchIds], [Project.attentionLines], [Project.tasks], [waitingLine]).
 */
class LandingPreview(cards: List<ProjectLanding>) {
    companion object {
        /** A Home landing card is at least this many task cards (size S) wide (#3166). */
        const val CARD_WIDTH_IN_TASK_CARDS = 2.0

        /** The Home grid's minimum column width in dp: the task cards' width times the factor, plus the card's padding. */
        fun cardMinimumWidth(zoom: Double, spacing: Double): Double =
            CARD_WIDTH_IN_TASK_CARDS * TaskCardSize.S.width(zoom) + 2 * spacing

        /** The most running batches a project's card shows. */
        const val BATCH_CAP = 3
    }

    class Project internal constructor(card: ProjectLanding) {
        val name = card.project
        val queuedCount = LandingCards.queuedCount(card)
        val problems = LandingCards.problems(card)
        private val running = LandingCards.runningBatches(card.batches)
        /** The first running batches' cards, in the Landing page's order. */
        val batches: List<LandingCards.BatchCard> = running.take(BATCH_CAP).map(LandingCards::batchCard)
        /** The running batches past the cap. */
        val moreBatches = running.size - batches.size
        val attentionLines = buildList {
            LandingCards.drainHold(card)?.let { add(it) }
            card.freezes.forEach {
                add("Frozen: ${it.reason}")
                addAll(LandingCards.freezeLines(it))
            }
            LandingCards.holdLines(card).forEach { add("Held: $it") }
        }
        private val lines = card.batches.filter { it.running }.map { batch ->
            batch to batch.members.map { it.task }.ifEmpty { batch.tasks }
        }
        val batchSummaries = lines.map { (batch, ids) ->
            val phase = batch.phase_words.ifEmpty { batch.state_text.ifEmpty { batch.phase } }
            val count = "${ids.size} task${if (ids.size == 1) "" else "s"}"
            listOf("Batch #${batch.id}", phase, count).filter { it.isNotEmpty() }.joinToString(" · ")
        }
        /** The batch each line of [batchSummaries] is about, in the same order. */
        val batchIds = lines.map { (batch, _) -> batch.id }
        private val taskIds = lines.flatMap { it.second }
        val tasks: List<TaskLanding> = taskIds.take(4).map { id ->
            card.items.firstOrNull { it.task == id }
                ?: TaskLanding(task = id, key = "#$id", project = card.project, status = "in_batch")
        }
        val moreTasks = taskIds.size - tasks.size
    }

    private val layout = LandingCards.layout(cards)
    val projects = layout.cards.take(3).map(::Project)
    val moreProjects = layout.cards.size - projects.size
    val waitingLine = layout.waiting.takeIf { it.isNotEmpty() }?.joinToString(", ", prefix = "Waiting: ")
    val idleLine = LandingCards.idleLine(layout.waiting)
    val isEmpty get() = projects.isEmpty() && waitingLine == null
}
