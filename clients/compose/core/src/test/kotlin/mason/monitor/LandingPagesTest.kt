// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.*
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
        assertEquals(LandingRoute.Queue("my app"), LandingPages.route(LandingPages.queueRoute("my app").name))
        assertEquals("mason://landing/queue/my%20app", LandingPages.queueRoute("my app").url)
        assertEquals(LandingPages.queueRoute("my app"), Page.from("mason://landing/queue/my%20app"))
        assertTrue(mason.v1.ViewKind.LANDING in MonitorConnection.subscribedViews(LandingPages.queueRoute("p")))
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
        assertEquals("Round 0: #1 #2 #3 #4, red: lint", t[0].text)
        assertEquals("Round 1 (half): #1 #2, green", t[1].text)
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

    /** A running batch with something for every section of the page (#4285, the Swift fixture). */
    private fun fullBatch() = BatchDetail(
        found = true,
        batch = BatchLine(
            id = 9, project = "mason", running = true, phase = "verifying", state_text = "running suites",
            card_text = "Red in tests, finding the cause", card_progress = 0.4, severity = "stuck", severity_reason = "no runner",
            eta_text = "lands ~07:25 if green", tasks = listOf(1L, 2L, 3L), landed = listOf(1L), parked = listOf(2L),
            split_round = 2, verify_round = 2, round_limit = 4, last_progress_ms = 120_000, rank_text = "running 1st of 2",
            priority = "high", lane = "clients", plan_note = "picked without conflicts",
            suites = listOf(BatchSuiteProgress(name = "cargo", place = "GitHub", done = 5, total = 9)),
            kept_apart = listOf(KeptApart(task = 7, text = "#7: predicted conflict with #1")),
        ),
        waiting_on = "a runner", waiting_ms = 240_000,
        members = (1..3).map { BatchMemberDetail(task = it.toLong(), title = "Title $it", standing = "standing $it") },
        red_tests = listOf(RedTest(suite = "cargo", name = "a::b")),
        fix_live = FixLive(kind = "repair session", elapsed_ms = 180_000, turns = 12, last_tool = "editing crates/core/src/access.rs"),
        fix_results = listOf(FixResult(round = 1, attempt = 1, outcome = "still red", files = listOf("a.rs", "b.rs"), summary = "Tried a fix.")),
        rungs = listOf(RungDetail(round = 1, name = "bisect", members = listOf(1L, 2L), verdict = "red")),
        steps = listOf(BatchStep(id = "forming", name = "forming", state = "done", entered_ms = 1000, left_ms = 2000)),
        suite_runs = listOf(BatchSuiteRun(suite = "cargo", scope = "whole")),
        splits = listOf(SplitNode(round = 1, tasks = listOf(1L, 2L), red = true, parent = -1)),
        resolver_runs = listOf(ResolverRunDetail(task = 3, files = listOf("landing.rs"), outcome = "resolved", ms = 180_000)),
        note = "a note", base_tip = "a".repeat(40), head = "b".repeat(40),
    )

    @Test
    fun batchPageSectionsAreInOrderAndEmptyOnesAreLeftOut() {
        val d = fullBatch()
        assertEquals(LandingPages.BatchSection.entries.toList(), LandingPages.batchSections(d))
        val bare = BatchDetail(batch = BatchLine(id = 4, phase = "landed"))
        assertEquals(listOf(LandingPages.BatchSection.Header), LandingPages.batchSections(bare))
        val done = d.copy(batch = d.batch!!.copy(running = false))
        assertFalse(LandingPages.BatchSection.Steps in LandingPages.batchSections(done))
        assertFalse(LandingPages.BatchSection.Happening in LandingPages.batchSections(done))

        assertTrue(LandingPages.isWideBatchPage(800.0))
        assertFalse(LandingPages.isWideBatchPage(799.0))
        assertFalse(LandingPages.isWideBatchPage(1200.0, compact = true))
        val wide = LandingPages.batchColumns(LandingPages.batchSections(d), wide = true)
        assertEquals(listOf("Happening", "Tasks", "RedTests", "Repairs"), wide.left.map { it.name })
        assertEquals(listOf("StepTimes", "SuiteRuns", "Split", "Why", "Links"), wide.right.map { it.name })
        val narrow = LandingPages.batchColumns(LandingPages.batchSections(d), wide = false)
        assertEquals(wide.left + wide.right, narrow.left)
        assertTrue(narrow.right.isEmpty())

        val header = LandingPages.batchHeader(d)
        assertEquals("Batch #9 · mason · 3 tasks", header.title)
        assertEquals("Red in tests, finding the cause", header.text)
        assertEquals(0.4, header.progress)
        assertEquals("stuck: no runner", header.reason)
        // An older daemon's batch: its state in words and no bar.
        val old = LandingPages.batchHeader(BatchDetail(batch = BatchLine(id = 9, state_text = "running suites", severity = "ok", severity_reason = "fine")))
        assertEquals("running suites", old.text)
        assertNull(old.progress)
        assertEquals("", old.reason)

        assertEquals(listOf("Waiting for a runner for 4 min", "Round 2 of at most 4", "Nothing reported for 2 min"), LandingPages.happeningLines(d))
        assertEquals("cargo on GitHub · 5 of 9 tests", LandingPages.suiteText(d.batch!!.suites[0]))

        // Split: grouped, and a task in the landing view keeps its item.
        val mine = TaskLanding(task = 3, batch = 9, status = "in_batch", title = "From the view")
        val groups = LandingPages.batchTasks(d, listOf(mine))
        assertEquals(listOf("Landed", "Parked", "Still verifying (round 2)"), groups.map { it.label })
        assertEquals("From the view", groups[2].items[0].title)
        assertEquals("standing 3", groups[2].items[0].standing)
        assertEquals("Title 1", groups[0].items[0].title)
        // A finished batch: number, title and standing.
        val over = LandingPages.batchTasks(done, emptyList())
        assertEquals("Not landed", over.last().label)
        val card = over[0].items[0]
        assertEquals("standing 1", LandingCards.extras(card))
        val content = LandingCards.taskContent(card)
        assertEquals(listOf("#1", "Title 1", "done"), listOf(content.key, content.title, content.status))
    }

    @Test
    fun repairsAndResolverRunsAreShownInWords() {
        val d = fullBatch()
        assertEquals(listOf("Repair session running for 3 min, 12 turns", "Now editing crates/core/src/access.rs"), LandingPages.liveRepairLines(d.fix_live!!))
        assertEquals(listOf("Repair, round 1, attempt 1: still red", "Files: a.rs, b.rs", "Tried a fix."), LandingPages.repairLines(d.fix_results[0]))
        assertEquals("Round 1, bisect (#1 #2): red", LandingPages.rungText(d.rungs[0]))
        assertEquals("Round 2, check of the base: no verdict yet", LandingPages.rungText(RungDetail(round = 2, name = "fix-base")))
        assertEquals("Conflict resolver on #3: resolved, landing.rs, 3 min", LandingPages.resolverText(d.resolver_runs[0]))
        assertEquals(
            LandingPages.WhyBadges(listOf("high", "client-only"), "running 1st of 2", listOf("keeps out: #7: predicted conflict with #1")),
            LandingPages.whyBadges(d.batch!!),
        )
    }
}
