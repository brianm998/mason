// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.ProjectLanding
import mason.v1.TaskLanding

/** The bounded preview of the Landing page shown on Home. */
class LandingPreview(cards: List<ProjectLanding>) {
    companion object {
        /** A Home landing card is at least this many task cards (size S) wide (#3166). */
        const val CARD_WIDTH_IN_TASK_CARDS = 2.0

        /** The Home grid's minimum column width in dp: the task cards' width times the factor, plus the card's padding. */
        fun cardMinimumWidth(zoom: Double, spacing: Double): Double =
            CARD_WIDTH_IN_TASK_CARDS * TaskCardSize.S.width(zoom) + 2 * spacing
    }

    class Project internal constructor(card: ProjectLanding) {
        val name = card.project
        val queuedCount = LandingCards.queuedCount(card)
        val attentionLines = buildList {
            LandingCards.drainHold(card)?.let { add(it) }
            card.freezes.forEach {
                add("Frozen: ${it.reason}")
                addAll(LandingCards.freezeLines(it))
            }
            LandingCards.holdLines(card).forEach { add("Held: $it") }
        }
        private val batches = card.batches.filter { it.running }.map { batch ->
            batch to batch.members.map { it.task }.ifEmpty { batch.tasks }
        }
        /** The running batches' ids, in the order of [batchSummaries] (a click opens the batch page). */
        val batchIds: List<Long> = batches.map { it.first.id }
        /** The running batches that carry steps: Home draws a strip for each (#2661). */
        val batchesWithSteps = batches.map { it.first }.filter { it.steps.isNotEmpty() }
        val batchSummaries = batches.map { (batch, ids) ->
            val phase = batch.phase_words.ifEmpty { batch.state_text.ifEmpty { batch.phase } }
            val count = "${ids.size} task${if (ids.size == 1) "" else "s"}"
            listOf("Batch #${batch.id}", phase, count).filter { it.isNotEmpty() }.joinToString(" · ")
        }
        private val taskIds = batches.flatMap { it.second }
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
    val isEmpty get() = projects.isEmpty() && waitingLine == null
}
