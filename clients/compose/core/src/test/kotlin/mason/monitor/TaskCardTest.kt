// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.BlockerLink
import mason.v1.GraphNeed
import mason.v1.GraphNode
import mason.v1.LandedCard
import mason.v1.TaskGraphView
import mason.v1.TaskRow
import kotlin.test.*

private typealias L = TaskCardLayout.Line

/** Task #2217: the same cases as the Swift TaskCardTests (#2216): sizes, content from the three sources, which lines fit. */
class TaskCardTest {
    private fun full() = TaskCardContent(
        id = 7, key = "#7", project = "mason", title = "Fix the thing", state = "developing", status = "running",
        activity = "writing code", step = "develop", check = "check: 3/9 tests", doing = "running tests",
        model = "deep (Opus medium)", stateSinceMs = 1000, typical = "usually 15 to 20 min",
        runOn = "runs on marmot", account = "main",
        blockers = listOf(TaskCardLink(2, "landed")), blocks = listOf(TaskCardLink(9)),
        issue = 5, issueUrl = "https://example.com/5", canApprove = true,
        summary = "word ".repeat(80), proposal = "agent · blocks · pipeline",
        testImmune = true, diagnosis = "ready",
    )

    /** Task #2835: the box grows with the text zoom; what a size shows does not change. */
    @Test fun theBoxGrowsWithTheZoomAndTheLinesDoNot() {
        for (size in TaskCardSize.entries) {
            assertEquals(size.width, size.width(1.0))
            assertEquals(size.width * 1.5, size.width(1.5), 0.001, size.name)
            assertEquals(size.height * 1.5, size.height(1.5), 0.001, size.name)
            val c = full().copy(countText = "3 of 9")
            val one = TaskCardLayout.fit(c, size, size.width, 1.0)
            for (z in listOf(1.5, 2.0)) {
                val f = TaskCardLayout.fit(c, size, size.width(z), z)
                assertEquals(one.lines, f.lines, "${size.name} zoom $z")
                assertEquals(one.titleLines, f.titleLines)
                assertEquals(one.height * z, f.height, 0.001)
                assertTrue(f.height <= size.height(z) + 0.001)
            }
        }
    }

    @Test fun theSixBoxes() {
        assertEquals(
            listOf(listOf(88.0, 36.0), listOf(128.0, 56.0), listOf(192.0, 92.0), listOf(256.0, 128.0), listOf(320.0, 180.0), listOf(384.0, 254.0)),
            TaskCardSize.entries.map { listOf(it.width, it.height) },
        )
        assertEquals(listOf("XS", "S", "M", "L", "XL", "XXL"), TaskCardSize.entries.map { it.name })
        assertEquals(TaskCardSize.XL, TaskCardSize.named("XL"))
        assertNull(TaskCardSize.named("huge"))
        val budgets = TaskCardSize.entries.map { it.lineBudget }
        assertEquals(budgets.sorted(), budgets)
        assertEquals(0, budgets.first())
    }

    @Test fun oldScalePreferencesMapToSizes() {
        val table = listOf(0.75 to TaskCardSize.XS, 1.0 to TaskCardSize.S, 1.25 to TaskCardSize.M, 1.5 to TaskCardSize.M,
            2.0 to TaskCardSize.L, 2.5 to TaskCardSize.XL, 3.0 to TaskCardSize.XXL)
        for ((scale, size) in table) assertEquals(size, TaskCardSize.fromLegacyScale(scale), "scale $scale")
        assertEquals(TaskCardSize.S, TaskCardSize.fromLegacyScale(Double.NaN))
        val prefs = MemoryPreferences()
        prefs.setDouble(MonitorModel.KEY_GRAPH_SCALE, 2.5)
        val m = MonitorModel(prefs)
        assertEquals(TaskCardSize.XL, m.graphSize, "the old key stands in until a new size is chosen")
        m.stepTaskCardSize("graph", true, MonitorModel.KEY_GRAPH_SCALE)
        assertEquals(TaskCardSize.XXL, m.graphSize)
        assertEquals(TaskCardSize.XXL, MonitorModel(prefs).graphSize)
    }

    @Test fun theSizeControlsStopAtXSAndXXL() {
        val m = MonitorModel(MemoryPreferences())
        assertEquals(TaskCardSize.S, m.taskCardSize("sidebar"), "the default is S")
        repeat(10) { m.stepTaskCardSize("sidebar", false) }
        assertEquals(TaskCardSize.XS, m.taskCardSize("sidebar"))
        assertFalse(m.canStepTaskCardSize("sidebar", false))
        assertTrue(m.canStepTaskCardSize("sidebar", true))
        repeat(10) { m.stepTaskCardSize("sidebar", true) }
        assertEquals(TaskCardSize.XXL, m.taskCardSize("sidebar"))
        assertFalse(m.canStepTaskCardSize("sidebar", true))
        assertEquals(TaskCardSize.S, m.taskCardSize("landed"), "each view keeps its own size")
    }

    @Test fun xsKeepsTheKeyLineAndBarOnly() {
        val f = TaskCardLayout.fit(full(), TaskCardSize.XS)
        assertEquals(emptyList(), f.lines)
        assertEquals(0, f.titleLines)
        assertFalse(f.showCount)
        assertTrue(f.height <= TaskCardSize.XS.height)
    }

    @Test fun sShowsTheTitleOnOneLine() {
        val f = TaskCardLayout.fit(full().copy(title = "long ".repeat(30)), TaskCardSize.S)
        assertEquals(listOf(L.TITLE), f.lines)
        assertEquals(1, f.titleLines)
    }

    @Test fun mAddsTheActivityAndTheCount() {
        val f = TaskCardLayout.fit(full().copy(countText = "3 of 9"), TaskCardSize.M)
        assertEquals(listOf(L.TITLE, L.ACTIVITY), f.lines)
        assertTrue(f.showCount)
        val two = TaskCardLayout.fit(full().copy(title = "long ".repeat(30)), TaskCardSize.M)
        assertEquals(2, two.titleLines)
        assertEquals(listOf(L.TITLE, L.ACTIVITY), two.lines)
        assertFalse(two.showCount)
    }

    @Test fun theActivityGivesWayBeforeTheTitleWhenTheCountTakesRoom() {
        val f = TaskCardLayout.fit(full().copy(countText = "3 of 9", title = "long ".repeat(30)), TaskCardSize.M)
        assertEquals(2, f.titleLines)
        assertEquals(listOf(L.TITLE), f.lines)
    }

    @Test fun lAddsTimeModelAndStep() {
        val f = TaskCardLayout.fit(full(), TaskCardSize.L)
        assertEquals(listOf(L.TITLE, L.ACTIVITY, L.TIME, L.MODEL, L.STEP), f.lines)
        assertFalse(f.shows(L.CHECK))
    }

    @Test fun xlAddsItsLinesWhenTheyFit() {
        val c = TaskCardContent(id = 1, key = "#1", title = "t", runOn = "runs on marmot", account = "main",
            blockers = listOf(TaskCardLink(2)), issue = 5, canApprove = true, check = "check")
        val f = TaskCardLayout.fit(c, TaskCardSize.XL)
        assertEquals(listOf(L.TITLE, L.CHECK, L.RUN_ON, L.ACCOUNT, L.BLOCKERS, L.ISSUE, L.APPROVE), f.lines)
    }

    @Test fun linesDropInTheStatedOrder() {
        val c = full().copy(summary = "", blocks = emptyList(), proposal = "", testImmune = false, diagnosis = "")
        val f = TaskCardLayout.fit(c, TaskCardSize.XL)
        assertEquals(listOf(L.TITLE, L.ACTIVITY, L.TIME, L.MODEL, L.STEP, L.CHECK, L.APPROVE), f.lines)
        val g = TaskCardLayout.fit(c.copy(countText = "3 of 9"), TaskCardSize.XL)
        assertEquals(listOf(L.TITLE, L.ACTIVITY, L.TIME, L.MODEL, L.STEP, L.APPROVE), g.lines)
        assertTrue(g.showCount)
    }

    @Test fun xxlDropsTheSummaryBlocksAndProposalFirst() {
        val f = TaskCardLayout.fit(full(), TaskCardSize.XXL)
        assertFalse(f.shows(L.SUMMARY))
        assertFalse(f.shows(L.BLOCKS))
        assertFalse(f.shows(L.PROPOSAL))
        assertTrue(f.shows(L.TITLE) && f.shows(L.ACTIVITY) && f.shows(L.TIME) && f.shows(L.MODEL))
    }

    @Test fun xxlShowsTheSummaryInAsManyLinesAsFit() {
        val c = TaskCardContent(id = 1, key = "#1", title = "t", summary = "word ".repeat(80),
            blocks = listOf(TaskCardLink(3)), proposal = "agent", testImmune = true)
        val f = TaskCardLayout.fit(c, TaskCardSize.XXL)
        assertEquals(listOf(L.TITLE, L.SUMMARY, L.BLOCKS, L.PROPOSAL, L.MARKS), f.lines)
        assertEquals(8, f.summaryLines)
        assertTrue(f.height <= TaskCardSize.XXL.height)
        assertEquals(1, TaskCardLayout.fit(c.copy(summary = "one line"), TaskCardSize.XXL).summaryLines)
    }

    @Test fun everySizeFitsItsBox() {
        for (count in listOf("", "3 of 9")) for (size in TaskCardSize.entries) {
            val f = TaskCardLayout.fit(full().copy(countText = count), size)
            assertTrue(f.height <= size.height, "${size.name} count '$count'")
        }
    }

    @Test fun aFluidWidthWrapsTheTitleByItsWidth() {
        val c = full().copy(title = "x".repeat(60))
        val wide = TaskCardLayout.fit(c, TaskCardSize.M, 600.0)
        val narrow = TaskCardLayout.fit(c, TaskCardSize.M, 100.0)
        assertEquals(1, wide.titleLines)
        assertEquals(2, narrow.titleLines)
        assertTrue(wide.height < narrow.height, "a fluid card is as tall as the lines that fit")
    }

    @Test fun contentFromARow() {
        val r = TaskRow(
            id = 12, key = "#12", title = "t", project = "p", state = "proposed", activity = "waiting for you",
            display = "deep (Opus medium)", model = "opus", typical = "usually 15 to 20 min", state_since_ms = 1_000,
            account = "work", run_on_override = "marmot", blocks = listOf(30),
            blocker_links = listOf(BlockerLink(task = 4, state = "landed")), blockers = listOf(4),
            issue = 8, issue_url = "https://example.com/8", proposal = "agent", test_immune = true,
            allowed_actions = listOf("approve"),
        )
        val c = TaskCardContent.of(r, canAct = true)
        assertEquals("deep (Opus medium)", c.model)
        assertEquals(listOf(TaskCardLink(4, "landed")), c.blockers)
        assertEquals("#4 (landed)", c.blockers.first().text)
        assertEquals(listOf(TaskCardLink(30)), c.blocks)
        assertTrue(c.canApprove)
        assertFalse(TaskCardContent.of(r, canAct = false).canApprove)
        assertEquals("runs on marmot", c.runOn)
        assertEquals("work", c.account)
        assertEquals("", TaskCardContent.of(r, showAccount = false).account)
        assertEquals("immune to testing", c.marks)
        assertEquals("12 min, usually 15 to 20 min", c.timeText(1_000 + 12 * 60_000))
        assertEquals("waiting", c.status)
    }

    @Test fun contentFromANodeUsesItsRowWhenSetAndItsOwnFieldsWhenNot() {
        var n = GraphNode(id = 3, key = "#3", title = "own title", project = "web", state = "developing", status = "running",
            status_text = "writing code", step = "develop", summary = "what it does",
            needs = listOf(GraphNeed(id = 2, state = "landed")))
        val own = TaskCardContent.of(n)
        assertEquals("own title", own.title)
        assertEquals("writing code", own.activity)
        assertEquals(listOf(TaskCardLink(2, "landed")), own.blockers)
        assertEquals("what it does", own.summary)
        assertEquals("", own.model)
        assertEquals("running", own.status)
        n = n.copy(row = TaskRow(id = 3, key = "#3", title = "row title", project = "web", state = "developing", display = "deep", account = "main"))
        val withRow = TaskCardContent.of(n)
        assertEquals("row title", withRow.title)
        assertEquals("deep", withRow.model)
        assertEquals("main", withRow.account)
        assertEquals("what it does", withRow.summary, "the summary comes from the node")
        assertEquals("running", withRow.status)
        for (size in TaskCardSize.entries) {
            assertTrue(TaskCardLayout.fit(TaskCardContent.of(GraphNode(id = 9)), size).height <= size.height)
        }
    }

    @Test fun contentFromALandedCard() {
        val c = TaskCardContent.of(LandedCard(id = 5, key = "#5", title = "done", batch = 12))
        assertEquals("done", c.status)
        assertEquals("landed in batch #12", c.activity)
        assertNull(c.timeText(0))
        assertEquals(listOf(L.TITLE, L.ACTIVITY), TaskCardLayout.fit(c, TaskCardSize.M).lines)
    }

    @Test fun geometryTakesItsCardBoxFromTheSize() {
        val v = TaskGraphView(nodes = listOf(GraphNode(id = 1, slot = 0), GraphNode(id = 2, slot = 1)))
        for (size in TaskCardSize.entries) {
            val g = TaskGraphGeometry.of(v, size = size)
            assertEquals(size.width, g.cardWidth)
            assertEquals(size.height, g.cardHeight)
            assertEquals(12.0, g.cardRect(1, 0).minX - g.cardRect(0, 0).maxX, 0.001)
        }
    }

    @Test fun contentCarriesThePriority() {
        val c = TaskCardContent.of(TaskRow(id = 3, key = "#3", priority = "high"))
        assertEquals("high", c.priority)
        assertEquals("High", c.priorityWord)
        assertEquals("priority high", c.priorityPhrase)
        assertEquals("", TaskCardContent.of(TaskRow(id = 3)).priorityPhrase)
    }

    @Test fun normalIsQuietAtSmallSizes() {
        val n = TaskCardContent(priority = "normal")
        assertEquals("", n.priorityShown(TaskCardSize.XS))
        assertEquals("", n.priorityShown(TaskCardSize.S))
        assertEquals("Normal", n.priorityShown(TaskCardSize.M))
        for (l in listOf("urgent", "high", "low")) {
            val c = TaskCardContent(priority = l)
            for (size in TaskCardSize.entries) assertEquals(TaskPriority.label(l), c.priorityShown(size))
        }
    }

    @Test fun fitStillHoldsTheKeyLine() {
        for (size in TaskCardSize.entries) {
            val plain = TaskCardLayout.fit(full(), size)
            for (l in TaskPriority.LEVELS) {
                val f = TaskCardLayout.fit(full().copy(priority = l), size)
                assertEquals(plain, f, "${size.name} $l")
            }
        }
    }
}
