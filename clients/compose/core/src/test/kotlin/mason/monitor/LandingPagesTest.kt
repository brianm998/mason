// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.BatchDetail
import mason.v1.BatchHistory
import mason.v1.BatchHistoryLine
import mason.v1.BatchLine
import mason.v1.DebtLine
import mason.v1.DebtList
import mason.v1.SplitNode
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue

/** Fixtures shared with the Swift detail pages: batch #7 split over two rounds, history of 5 batches, two open debts. */
class LandingPagesTest {
    private fun h(id: Long, finished: Boolean = true) =
        BatchHistoryLine(id = id, project = "p", phase = if (finished) "landed" else "verifying", finished = finished, task_count = 2, started_ms = 1000, finished_ms = if (finished) 601_000 else 0, landed_count = if (finished) 2 else 0)

    @Test
    fun routesRoundTrip() {
        assertEquals(LandingRoute.Batch(7), LandingPages.route(LandingPages.batchRoute(7).name))
        assertEquals(LandingRoute.History("a:b"), LandingPages.route(LandingPages.historyRoute("a:b").name))
        assertEquals(LandingRoute.Debts("p"), LandingPages.route(LandingPages.debtRoute("p").name))
        assertNull(LandingPages.route("landing-batch:x"))
        assertNull(LandingPages.route("cpu"))
        assertEquals("Batch #7", LandingPages.title("landing-batch:7"))
    }

    @Test
    fun historyPagesAppendNewestFirstWithoutRepeats() {
        val first = HistoryPages().with(BatchHistory(project = "p", batches = listOf(h(5), h(4), h(3)), next_before = 3), append = false)
        assertEquals(listOf(5L, 4L, 3L), first.rows.map { it.id })
        assertTrue(first.hasMore)
        val second = first.with(BatchHistory(project = "p", batches = listOf(h(3), h(2), h(1)), next_before = 0), append = true)
        assertEquals(listOf(5L, 4L, 3L, 2L, 1L), second.rows.map { it.id })
        assertFalse(second.hasMore)
        // A first page replaces; another project's page never joins this one.
        assertEquals(listOf(9L), second.with(BatchHistory(project = "p", batches = listOf(h(9))), append = false).rows.map { it.id })
        assertEquals(listOf(8L), second.with(BatchHistory(project = "q", batches = listOf(h(8))), append = true).rows.map { it.id })
    }

    @Test
    fun historyPath() {
        assertEquals("/batches?project=my+proj&before=0&limit=20", LandingPages.historyPath("my proj", 0))
    }

    @Test
    fun historyRowText() {
        assertEquals("Batch #5 · landed · 2 tasks · 2 landed · took 10 min", LandingPages.historyRowText(h(5), 0))
        assertEquals("Batch #6 · verifying (running) · 2 tasks · took 1 min", LandingPages.historyRowText(h(6, false), 61_000))
    }

    private fun debt(id: Long, status: String = "open") = DebtLine(id = id, task = 3, scope = "suite:it", reason = "skipped", status = status, created_ms = 1000, state = "owed", state_why = "no runner yet")

    @Test
    fun debtRowText() {
        assertEquals("#1 task #3 suite:it: skipped · 2 min old · owed: no runner yet · never tried", LandingPages.debtRowText(debt(1), 121_000))
        val tried = debt(2).copy(attempts = 2, last_attempt_ms = 61_000, last_result = "red")
        assertEquals("#2 task #3 suite:it: skipped · 2 min old · owed: no runner yet · tried 2 times, last red 1 min ago", LandingPages.debtRowText(tried, 121_000))
        assertTrue(LandingPages.debtRowText(DebtLine(id = 4), 0).contains("no reason given"))
    }

    @Test
    fun onlyUnresolvedDebtsAreShownOldestFirst() {
        val l = DebtList(debts = listOf(debt(3).copy(created_ms = 5000), debt(2, "paid"), debt(1, "waived"), debt(4)))
        assertEquals(listOf(4L, 3L), LandingPages.unresolved(l).map { it.id })
        assertTrue(LandingPages.unresolved(null).isEmpty())
    }

    @Test
    fun actionVisibility() {
        val owner = LandingPages.debtActions(owner = true, readOnly = false)
        assertTrue(owner.pay && owner.waive)
        val other = LandingPages.debtActions(owner = false, readOnly = false)
        assertFalse(other.pay || other.waive)
        val ro = LandingPages.debtActions(owner = true, readOnly = true)
        assertFalse(ro.pay || ro.waive)
        assertFalse(LandingPages.waiveReasonOk("  "))
        assertTrue(LandingPages.waiveReasonOk("not needed"))
    }

    @Test
    fun splitTreeIndentsByParentAndSurvivesBadParents() {
        val s = listOf(
            SplitNode(round = 0, tasks = listOf(1L, 2L, 3L, 4L), red = true, why = "lint", parent = -1),
            SplitNode(round = 1, tasks = listOf(1L, 2L), red = false, parent = 0),
            SplitNode(round = 1, tasks = listOf(3L, 4L), red = true, parent = 0),
            SplitNode(round = 2, tasks = listOf(3L), red = true, parent = 2),
        )
        val t = LandingPages.splitTree(s)
        assertEquals(listOf(0, 1, 1, 2), t.map { it.depth })
        assertEquals("Round 0: #1 #2 #3 #4 — red (lint)", t[0].text)
        assertEquals("Round 1: #1 #2 — green", t[1].text)
        // Self parent, out-of-range parent and a loop all become top nodes.
        val bad = LandingPages.splitTree(listOf(
            SplitNode(tasks = listOf(1L), parent = 0), SplitNode(tasks = listOf(2L), parent = 9),
            SplitNode(tasks = listOf(3L), parent = 3), SplitNode(tasks = listOf(4L), parent = 2)))
        assertEquals(4, bad.size)
        assertTrue(bad.all { it.depth <= 1 })
    }

    @Test
    fun phaseAndWaitText() {
        val b = BatchLine(id = 7, phase = "verifying", phase_ms = 720_000, typical_ms = 480_000)
        assertEquals("verifying for 12 min (typical 8 min)", LandingPages.phaseText(b))
        assertEquals("verifying for 12 min (no typical time yet)", LandingPages.phaseText(b.copy(typical_ms = 0)))
        assertEquals("Waiting for a runner for 42 s", LandingPages.waitText(BatchDetail(waiting_on = "a runner", waiting_ms = 42_000)))
        assertNull(LandingPages.waitText(BatchDetail()))
    }

    @Test
    fun answersParseFromJson() {
        val d = Codec.message("""{"found":true,"batch":{"id":7,"project":"p"},"waiting_on":"CI queued"}""", BatchDetail::class.java)
        assertEquals(7L, d?.batch?.id)
        assertEquals("CI queued", d?.waiting_on)
        assertNull(Codec.message("not json", BatchDetail::class.java))
    }

    @Test
    fun payNoticeReadsQueuedPaidAndNotPaid() {
        assertEquals("Queued: 2 ahead.", LandingPages.payNotice("""{"queued":true,"ahead":2,"detail":"queued: 2 ahead of it"}"""))
        assertEquals("Paid.", LandingPages.payNotice("""{"paid":true}"""))
        assertEquals("Not paid:", LandingPages.payNotice("""{"paid":false}"""))
    }
}
