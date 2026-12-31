// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.BatchLine
import mason.v1.BatchMember
import mason.v1.FreezeLine
import mason.v1.ProjectLanding
import mason.v1.TaskLanding
import mason.v1.ViewKind
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue

class LandingPreviewTest {
    private fun project(name: String, landing: Int = 0, queued: Int = 0) = ProjectLanding(
        project = name,
        items = (1..landing + queued).map { i ->
            TaskLanding(task = i.toLong(), key = "#$i", status = if (i <= landing) "in_batch" else "queued")
        },
        batches = if (landing == 0) emptyList() else listOf(
            BatchLine(id = 7, running = true, phase = "verifying", phase_words = "running suites",
                state_text = "running suites: lint on GitHub", tasks = (1L..landing.toLong()).toList()),
        ),
    )

    @Test fun capsUseLandingCardOrderAndCountEverythingPastTheCaps() {
        val cards = listOf(
            project("echo", queued = 1), project("delta", queued = 2), project("charlie", landing = 3),
            project("bravo", queued = 3), project("alpha", landing = 6, queued = 2), project("idle"),
        )
        val preview = LandingPreview(cards)
        val names = preview.projects.map { it.name }
        assertEquals(LandingCards.layout(cards).cards.take(3).map { it.project }, names)
        assertEquals(listOf("alpha", "charlie", "bravo"), names)
        assertEquals(2, preview.moreProjects)
        val first = preview.projects.first()
        assertEquals(listOf("Batch #7 · running suites · 6 tasks"), first.batchSummaries)
        assertEquals(2, first.queuedCount)
        assertEquals(listOf(1L, 2L, 3L, 4L), first.tasks.map { it.task })
        assertEquals(2, first.moreTasks)
        assertEquals(0, preview.projects[1].moreTasks)
        assertTrue(preview.projects[2].tasks.isEmpty())
    }

    @Test fun homeShowsThreeBatchCardsInLandingOrderAndCountsTheRest() {
        val card = project("alpha", queued = 4).copy(batches = listOf(9L, 3L, 8L, 5L, 1L, 2L).map { id ->
            BatchLine(id = id, running = id != 8L, card_text = "batch $id", tasks = listOf(id))
        })
        val first = LandingPreview(listOf(card)).projects.single()
        assertEquals(listOf(9L, 3L, 5L), first.batches.map { it.id })
        assertEquals(LandingCards.batchCard(card.batches.first()), first.batches.first())
        assertEquals(2, first.moreBatches)
        assertEquals(4, first.queuedCount)
        assertEquals(listOf(9L, 3L, 5L, 1L, 2L), first.batchIds)
        assertEquals(first.batchSummaries.size, first.batchIds.size)

        // An older daemon sends no card line: lowest number first.
        val old = card.copy(batches = card.batches.map { it.copy(card_text = "") })
        assertEquals(listOf(1L, 2L, 3L), LandingPreview(listOf(old)).projects.single().batches.map { it.id })
        assertEquals("Idle: a, b", LandingPreview(listOf(project("b"), project("a"))).idleLine)
    }

    @Test fun frozenProjectShowsTheFreezeHoldAndDrain() {
        val frozen = project("frozen").copy(
            freezes = listOf(FreezeLine(reason = "base failed", fix_note = "Fix #42 is testing")),
            holds = listOf("operator pause", ""),
            drain_hold = "not forming: held for the masond update",
        )
        val card = LandingPreview(listOf(frozen, project("idle"))).projects.single()
        assertEquals("frozen", card.name)
        assertEquals(listOf(
            "not forming: held for the masond update", "Frozen: base failed",
            "Fix #42 is testing", "Held: operator pause",
        ), card.attentionLines)
        assertEquals(listOf(
            "not forming: held for the masond update", "Frozen: base failed · Fix #42 is testing",
            "Held: operator pause",
        ), card.problems.map { it.line })
        assertEquals(0, card.queuedCount)
    }

    @Test fun waitingAndEmptyAreDistinct() {
        val waiting = LandingPreview(listOf(project("c"), project("a"), project("b")))
        assertTrue(waiting.projects.isEmpty())
        assertEquals("Waiting: a, b, c", waiting.waitingLine)
        assertFalse(waiting.isEmpty)
        val empty = LandingPreview(emptyList())
        assertTrue(empty.isEmpty)
        assertNull(empty.waitingLine)
        assertEquals(0, empty.moreProjects)
    }

    @Test fun batchMembersTakePriorityAndMissingItemsGetCards() {
        val card = project("web", landing = 2).copy(batches = listOf(
            BatchLine(id = 7, running = true, phase = "verifying", state_text = "running lint",
                tasks = listOf(1L, 2L), members = listOf(BatchMember(task = 3L))),
            BatchLine(id = 8, phase = "landed", tasks = listOf(4L)),
        ))
        val project = LandingPreview(listOf(card)).projects.single()
        assertEquals(listOf("Batch #7 · running lint · 1 task"), project.batchSummaries)
        assertEquals(listOf(7L), project.batchIds)
        assertEquals(TaskLanding(task = 3L, key = "#3", project = "web", status = "in_batch"), project.tasks.single())
    }

    @Test fun landingIsSubscribedOnHomeAndLanding() {
        val model = MonitorModel()
        fun views() = MonitorConnection.subscribeMessage(model).subscribe?.views.orEmpty()

        assertTrue(ViewKind.LANDING in views())
        model.openLanding("alpha")
        assertEquals(Page.Landing, model.page)
        assertEquals("alpha", model.landingFocus)
        assertTrue(ViewKind.LANDING in views())
        model.consumeLandingFocus("alpha")
        assertNull(model.landingFocus)
        model.openLanding("bravo")
        model.go(Page.Usage)
        assertNull(model.landingFocus)
        assertFalse(ViewKind.LANDING in views())
    }
}
