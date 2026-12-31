// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.BatchLine
import mason.v1.DebtLine
import mason.v1.FlakyTests
import mason.v1.FreezeLine
import mason.v1.Blocker
import mason.v1.KeptApart
import mason.v1.LandingView
import mason.v1.PlannedGroup
import mason.v1.ProjectLanding
import mason.v1.TaskLanding
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

class LandingCardsTest {
    private fun queued(t: Long) = TaskLanding(task = t, status = "queued", position = 1)
    private fun live(id: Long) = BatchLine(id = id, running = true, phase = "verifying", tasks = listOf(id))

    /** The three-project fixture of the exit test: busy has a batch, a planned group and a debt; mid has queued tasks; quiet is idle. */
    private fun fixture() = listOf(
        ProjectLanding(project = "quiet"),
        ProjectLanding(project = "mid", items = listOf(queued(5), queued(6)),
            planned = listOf(PlannedGroup(ordinal = 1, tasks = listOf(5L, 6L)))),
        ProjectLanding(project = "busy", batches = listOf(live(3)),
            items = listOf(TaskLanding(task = 3, status = "in_batch", batch = 3), queued(4)),
            planned = listOf(PlannedGroup(ordinal = 1, tasks = listOf(4L))),
            debts = listOf(DebtLine(id = 1))),
    )

    @Test
    fun anUpdateDrainShowsOnThePageAndOnTheHeldCard() {
        assertEquals(null, LandingCards.drainLine(LandingView()))
        assertEquals("masond update is draining", LandingCards.drainLine(LandingView(drain = "masond update is draining")))
        assertEquals(null, LandingCards.drainHold(ProjectLanding(project = "star")))
        val held = ProjectLanding(
            project = "star", drain_hold = "not forming: held for the masond update (since 18:48)",
            freezes = listOf(FreezeLine(project = "star", reason = "red")),
        )
        assertEquals("not forming: held for the masond update (since 18:48)", LandingCards.drainHold(held))
    }

    @Test
    fun theRedAndConfirmingLinesAreSeparate() {
        val none = ProjectLanding(project = "star")
        assertEquals(null, LandingCards.developRed(none))
        assertEquals(null, LandingCards.developConfirming(none))
        val line = "1 fixed test being confirmed on develop (#7 17/20)"
        val confirming = ProjectLanding(project = "star", develop_confirming = line)
        assertEquals(null, LandingCards.developRed(confirming))
        assertEquals(line, LandingCards.developConfirming(confirming))
        val red = "develop red at 0123456789: 1 test (fix #9)"
        assertEquals(red, LandingCards.developRed(confirming.copy(develop_red = red)))
    }

    @Test
    fun cardsOrderMostContentFirstAndWaitingListsOnlyIdle() {
        assertEquals(listOf("busy", "mid"), LandingCards.ordered(fixture()).map { it.project })
        assertEquals(listOf("quiet"), LandingCards.waiting(fixture()))
    }

    @Test
    fun tiesBreakByProjectName() {
        val a = ProjectLanding(project = "b", items = listOf(queued(1)))
        val b = ProjectLanding(project = "a", items = listOf(queued(2)))
        assertEquals(listOf("a", "b"), LandingCards.ordered(listOf(a, b)).map { it.project })
        assertEquals(listOf("a", "b"), LandingCards.ordered(listOf(b, a)).map { it.project })
    }

    @Test
    fun aDebtOrFreezeOrFinishedBatchOnlyHandling() {
        val debt = ProjectLanding(project = "d", debts = listOf(DebtLine(id = 2)))
        val old = ProjectLanding(project = "o", batches = listOf(BatchLine(id = 1, phase = "landed")))
        assertTrue(!LandingCards.isIdle(debt))
        assertTrue(LandingCards.isIdle(old))
        assertEquals(emptyList(), LandingCards.liveBatches(old))
    }

    @Test
    fun widthIsClampedAndDragMovesTheRightEdgeWithThePointerAndTheLeftAgainst() {
        assertEquals(LandingCards.MIN_WIDTH, LandingCards.clampWidth(10.0))
        assertEquals(LandingCards.MAX_WIDTH, LandingCards.clampWidth(1e9))
        assertEquals(LandingCards.MIN_WIDTH, LandingCards.clampWidth(Double.NaN))
        assertEquals(360.0, LandingCards.defaultWidth(300.0))
        assertEquals(400.0, LandingCards.dragged(360.0, 40.0, leftEdge = false))
        assertEquals(400.0, LandingCards.dragged(360.0, -40.0, leftEdge = true))
        assertEquals(LandingCards.MIN_WIDTH, LandingCards.dragged(300.0, -100.0, leftEdge = false))
    }

    @Test
    fun aSplitBatchShowsLandedParkedAndTheRest() {
        assertTrue(LandingCards.split(live(1)).isEmpty())
        val b = BatchLine(id = 9, split_round = 2, tasks = listOf(1L, 2L, 3L, 4L), landed = listOf(1L), parked = listOf(2L))
        val s = LandingCards.split(b)
        assertEquals(listOf("Landed", "Parked", "Verifying (round 2)"), s.map { it.label })
        assertEquals(listOf(3L, 4L), s[2].tasks)
    }

    @Test
    fun aHeldBackMemberIsSentBackNotVerifying() {
        val b = BatchLine(id = 9, phase = "verifying", split_round = 1, tasks = listOf(1L, 2L, 3L), held_back = listOf(1L))
        val s = LandingCards.split(b)
        assertEquals(listOf("Sent back", "Verifying (round 1)"), s.map { it.label })
        assertEquals(listOf(2L, 3L), s[1].tasks)
    }

    @Test
    fun aFirstRoundBatchWithNothingHeldIsNotSplit() {
        assertTrue(LandingCards.split(BatchLine(id = 9, phase = "verifying", split_round = 1, tasks = listOf(1L, 2L))).isEmpty())
    }

    @Test
    fun aPromotingBatchListsItsRestAsPushing() {
        val b = BatchLine(id = 9, phase = "promoting", split_round = 2, tasks = listOf(1L, 2L, 3L), landed = listOf(1L))
        assertEquals(listOf("Landed", "Pushing"), LandingCards.split(b).map { it.label })
    }

    @Test
    fun plannedGroupsAreInLandingOrderFirstOnTop() {
        val c = ProjectLanding(project = "p", planned = listOf(
            PlannedGroup(ordinal = 2, tasks = listOf(3L), ends_text = "end of the queue"),
            PlannedGroup(ordinal = 1, tasks = listOf(1L, 2L), ends_text = "full at 2 tasks", starts = "now"),
        ))
        val g = LandingCards.plannedOrdered(c)
        assertEquals(listOf(1, 2), g.map { it.ordinal })
        assertEquals("Next batch · 2 tasks · full at 2 tasks", LandingCards.plannedText(g[0], true))
        assertEquals("Then · 1 task · end of the queue", LandingCards.plannedText(g[1], false))
    }

    @Test
    fun aPlannedGroupShowsWhenItLandsAndABatchShowsItsFinish() {
        val g = PlannedGroup(ordinal = 1, tasks = listOf(1L), ends_text = "full at 1 tasks", lands_text = "lands ~09:10")
        assertEquals("Next batch · 1 task · full at 1 tasks · lands ~09:10", LandingCards.plannedText(g, true))
        val b = mason.v1.BatchLine(id = 7, eta_text = "lands ~07:25 if green, +~40 min per red round")
        assertEquals("lands ~07:25 if green, +~40 min per red round", LandingPages.etaText(b))
        assertEquals(null, LandingPages.etaText(mason.v1.BatchLine(id = 8)))
    }

    @Test
    fun debtLineAndRoutes() {
        assertEquals("1 debt", LandingCards.debtsLink(ProjectLanding(project = "p", debts = listOf(DebtLine(id = 1)))))
        assertEquals("3 debts", LandingCards.debtsLink(ProjectLanding(project = "p", debts = (1L..3L).map { DebtLine(id = it) })))
        assertEquals(Page.Section("landing-debts:p"), LandingCards.debtRoute("p"))
    }

    @Test
    fun aFreezeCardShowsTheFixTaskLineTheRunAndEveryHold() {
        val f = FreezeLine(
            project = "star", fix_task = 2045, fix_needs_approval = true,
            fix_note = "fix task #2045 is waiting for your approval",
            lifting = "lifting: CI running on abc1234", run_url = "https://example.test/runs/1",
        )
        assertEquals(
            listOf("fix task #2045 is waiting for your approval", "lifting: CI running on abc1234", "failing run: https://example.test/runs/1"),
            LandingCards.freezeLines(f),
        )
        assertTrue(LandingCards.canApproveFix(f))
        assertTrue(!LandingCards.canApproveFix(f.copy(fix_needs_approval = false)))
        val c = ProjectLanding(project = "star", freezes = listOf(f), holds = listOf("frozen: static red", "held for the takeover (no time)"))
        assertEquals(2, LandingCards.holdLines(c).size)
        assertTrue(!LandingCards.isIdle(c))
    }

    @Test
    fun batchSizeCountsTheTasksTheBatchFormedWith() {
        assertEquals("1 task", LandingCards.batchSizeText(BatchLine(id = 1, tasks = listOf(1L))))
        assertEquals("12 tasks", LandingCards.batchSizeText(BatchLine(id = 1, tasks = (1L..12L).toList())))
        val old = BatchLine(id = 1, members = (1L..3L).map { mason.v1.BatchMember(task = it) })
        assertEquals("3 tasks", LandingCards.batchSizeText(old))
        assertEquals("2 tasks", LandingCards.batchSizeText(BatchLine(id = 1), rows = 2))
    }

    @Test
    fun plannedBadgesShowRankPriorityLaneAndKeptApart() {
        val g = PlannedGroup(
            ordinal = 2, tasks = listOf(3L), rank_text = "lands 2nd", priority = "high", lane = "clients", lane_text = "client-only",
            kept_apart = listOf(KeptApart(task = 3, text = "#3: predicted conflict with #1 (batch #9)")),
            waits_on = Blocker(kind = "cap", text = "1 of 1 Rust batch running"),
        )
        val b = LandingCards.plannedBadges(g)
        assertEquals(listOf("lands 2nd", "high priority", "client-only"), b.chips)
        assertEquals(listOf("#3: predicted conflict with #1 (batch #9)", "waits on: 1 of 1 Rust batch running"), b.lines)
    }

    @Test
    fun runningBatchKeepsOutLine() {
        val bt = BatchLine(id = 9, rank_text = "running 1st of 2 · high priority", priority = "high",
            kept_apart = listOf(KeptApart(task = 3, text = "#3 predicted conflict"), KeptApart(task = 4, text = "#4 lane")))
        val b = LandingCards.batchBadges(bt)
        assertEquals(listOf("running 1st of 2 · high priority"), b.chips)
        assertEquals(listOf("keeps out: #3 predicted conflict; #4 lane"), b.lines)
    }

    @Test
    fun olderDaemonShowsNoBadges() {
        assertTrue(LandingCards.plannedBadges(PlannedGroup(ordinal = 1, tasks = listOf(1L))).isEmpty)
        assertTrue(LandingCards.batchBadges(BatchLine(id = 1)).isEmpty)
    }

    @Test
    fun batchCardsKeepTheDaemonsOrderAndSortByIdWithoutIt() {
        fun c(vararg b: BatchLine) = ProjectLanding(project = "p", batches = b.toList())
        val told = c(live(8).copy(card_text = "Testing"), live(3), BatchLine(id = 1, phase = "landed"))
        assertEquals(listOf(8L, 3L), LandingCards.liveBatches(told).map { it.id })
        assertEquals(listOf(3L, 8L), LandingCards.liveBatches(c(live(8), live(3))).map { it.id })
        val card = LandingCards.batchCard(live(8).copy(card_text = "Testing", card_progress = 1.5, severity = "stuck", severity_reason = "lint"))
        assertEquals(LandingCards.BatchCard(8, "Batch #8", "1 task", "Testing", 1.0, "stuck", "lint"), card)
        val old = LandingCards.batchCard(live(3).copy(severity = "ok", severity_reason = "fine"))
        assertEquals(LandingCards.BatchCard(3, "Batch #3", "1 task", "verifying", null, "ok", ""), old)
    }

    @Test
    fun twoPlannedCardsAndACountOfTheRest() {
        val groups = listOf(
            PlannedGroup(ordinal = 3, tasks = listOf(4L, 5L)),
            PlannedGroup(ordinal = 1, tasks = listOf(1L, 2L), starts = "now", lands_text = "lands ~09:10"),
            PlannedGroup(ordinal = 2, tasks = listOf(3L), ends_text = "end of the queue"),
        )
        val c = ProjectLanding(project = "p", planned = groups, items = listOf(queued(6)))
        val s = LandingCards.waitingSummary(c)
        assertEquals(
            listOf(
                LandingCards.PlannedCard(1, "Next batch", "2 tasks", "Starts: now"),
                LandingCards.PlannedCard(2, "Then", "1 task", "end of the queue"),
            ),
            s.planned,
        )
        assertEquals("+3 more tasks waiting", s.more)
        assertEquals("1 task waiting", LandingCards.waitingSummary(ProjectLanding(project = "p", items = listOf(queued(6)))).more)
        assertEquals(null, LandingCards.waitingSummary(ProjectLanding(project = "p")).more)
    }

    @Test
    fun aProjectsProblemsAreOneLineEachWithTheFullTextKept() {
        val f = FreezeLine(project = "star", reason = "static red", fix_note = "fix task #2 is running", run_url = "https://example.test/1")
        val c = ProjectLanding(
            project = "star", drain_hold = "draining", develop_red = "develop red", develop_confirming = "confirming",
            freezes = listOf(f), holds = listOf("frozen: static red", "held for the takeover"),
            mode = "default", mode_error = "bad mode",
        )
        val p = LandingCards.problems(c)
        assertEquals(
            listOf(
                "draining", "develop red", "confirming",
                "Frozen: static red · fix task #2 is running · failing run: https://example.test/1",
                "Held: held for the takeover", "Landing settings: bad mode",
            ),
            p.map { it.line },
        )
        assertEquals("Frozen: static red\nfix task #2 is running\nfailing run: https://example.test/1", p[3].full)
        assertEquals(listOf(true, true, false, true, true, true), p.map { it.attention })
        assertEquals(List(p.size) { false }, p.map { it.warning })
        val flaky = LandingCards.problems(c.copy(develop_flaky = FlakyTests(line = "2 flaky tests being fixed on develop (#7)")))
        assertEquals(
            listOf("draining", "develop red", "\u26A0\uFE0E 2 flaky tests being fixed on develop (#7)", "confirming"),
            flaky.take(4).map { it.line },
        )
        assertEquals(LandingCards.ProblemKind.DevelopFlaky, flaky[2].kind)
        assertEquals(listOf(true, true, false, false), flaky.take(4).map { it.attention })
        assertEquals(listOf(false, false, true, false), flaky.take(4).map { it.warning })
        assertEquals(null, LandingCards.developFlaky(c.copy(develop_flaky = FlakyTests())))
        assertEquals(null, LandingCards.settingsText(c))
        assertEquals("batch of 3", LandingCards.settingsText(c.copy(mode = "batch of 3")))
        assertEquals("Idle: a, b", LandingCards.idleLine(listOf("a", "b")))
        assertEquals(null, LandingCards.idleLine(emptyList()))
    }
}
