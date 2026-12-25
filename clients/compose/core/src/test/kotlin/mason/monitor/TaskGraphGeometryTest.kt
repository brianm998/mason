// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.GraphBand
import mason.v1.GraphEdge
import mason.v1.GraphGroup
import mason.v1.GraphNode
import mason.v1.GraphZone
import mason.v1.TaskGraphView
import mason.v1.View
import kotlin.test.*

/** Task #2093: the same cases and numbers as the Swift TaskGraphGeometryTests (#2092). */
class TaskGraphGeometryTest {
    private fun node(id: Long, slot: Int, lane: Int, status: String = "running") =
        GraphNode(id = id, key = "#$id", slot = slot, lane = lane, status = status)

    private fun zone(title: String, a: Int, b: Int) = GraphZone(title = title, first_slot = a, last_slot = b, count = b - a + 1)

    private fun fixture() = TaskGraphView(
        nodes = listOf(node(1, 0, 0), node(2, 1, 0), node(3, 2, 1), node(4, 3, 1, "done")),
        edges = listOf(GraphEdge(from = 1, to = 3), GraphEdge(from = 1, to = 2, arc = true)),
        zones = listOf(zone("Queued", 0, 0), zone("Developing", 1, 2), zone("Landed", 3, 3)),
    )

    @Test fun holdEdgeKeepsItsKind() {
        val v = fixture().copy(edges = listOf(GraphEdge(from = 1, to = 3, kind = "blocker"), GraphEdge(from = 1, to = 2, kind = "hold")))
        val paths = TaskGraphGeometry.of(v).edges(v)
        assertEquals(listOf("blocker", "hold"), paths.map { it.kind })
        assertEquals(listOf(false, true), paths.map { it.isHold })
    }

    @Test fun waitEdgeReadsAsAWait() {
        val v = fixture().copy(edges = listOf(GraphEdge(from = 1, to = 3, kind = "wait")))
        val p = TaskGraphGeometry.of(v).edges(v).single()
        assertEquals(true, p.isWait)
        assertEquals(false, p.isHold)
    }

    @Test fun pageRoundTripsThroughItsAddress() {
        assertEquals("mason://graph", Page.Graph.url)
        assertEquals(Page.Graph, Page.from(Page.Graph.url))
        assertNull(Page.from("mason://graph/x"))
    }

    @Test fun cardsHaveOneXPerSlotAndLanesStack() {
        val g = TaskGraphGeometry.of(fixture())
        assertEquals(4, g.slotCount)
        assertEquals(2, g.laneCount)
        assertEquals(4, (0 until 4).map { g.cardRect(it, 0).minX }.toSet().size)
        assertEquals(12.0, g.cardRect(1, 0).minX - g.cardRect(0, 0).maxX)
        assertEquals(20.0, g.cardRect(0, 1).minY - g.cardRect(0, 0).maxY)
        assertEquals(96.0, g.cardRect(0, 0).width)
        assertEquals(44.0, g.cardRect(0, 0).height)
        assertTrue(g.cardRect(0, 0).minY > TaskGraphGeometry.HEADING_HEIGHT)
        val canvas = GRect(0.0, 0.0, g.canvasWidth, g.canvasHeight)
        for (n in fixture().nodes) assertTrue(canvas.contains(g.cardRect(n)), "${n.key} outside the canvas")
    }

    @Test fun straightAndArcEdges() {
        val g = TaskGraphGeometry.of(fixture())
        val a = g.cardRect(0, 0)
        val c = g.cardRect(2, 1)
        val b = g.cardRect(1, 0)
        val straight = g.edge(a, c, arc = false)
        assertNull(straight.control)
        // The arrow leaves the waiting task (c) and its tip is on the blocker (a).
        assertEquals(GPoint(c.minX, c.midY), straight.start)
        assertEquals(GPoint(a.maxX, a.midY), straight.end)
        val arc = g.edge(a, b, arc = true)
        assertTrue(arc.control!!.y < a.minY, "the arc rises above the lane")
        assertEquals(GPoint(b.midX, b.minY), arc.start)
        assertEquals(GPoint(a.midX, a.minY), arc.end)
        assertEquals(2, g.edges(fixture()).size)
    }

    @Test fun backwardsEdgeEndsAtTheNearSide() {
        val g = TaskGraphGeometry(4, 1)
        val left = g.cardRect(0, 0)
        val right = g.cardRect(3, 0)
        val e = g.edge(right, left, arc = false)
        assertEquals(left.maxX, e.start.x)
        assertEquals(right.minX, e.end.x)
    }

    private fun assertOnEdge(r: GRect, p: GPoint) {
        val onX = p.x == r.minX || p.x == r.maxX
        val onY = p.y == r.minY || p.y == r.maxY
        assertTrue((onX && p.y in r.minY..r.maxY) || (onY && p.x in r.minX..r.maxX), "$p is not on the edge of $r")
    }

    @Test fun arrowTipSitsOnTheBlockersEdge() {
        val g = TaskGraphGeometry(4, 2)
        val blocker = g.cardRect(1, 0)
        // Blocker to the left of the waiting task.
        val l = g.edge(blocker, g.cardRect(3, 0), arc = false)
        assertEquals(GPoint(blocker.maxX, blocker.midY), l.end)
        assertOnEdge(blocker, l.end)
        // Blocker to the right of the waiting task.
        val r = g.edge(blocker, g.cardRect(0, 0), arc = false)
        assertEquals(GPoint(blocker.minX, blocker.midY), r.end)
        assertOnEdge(blocker, r.end)
        // An arc ends on the blocker's top, the wings behind the tip.
        val a = g.edge(blocker, g.cardRect(3, 0), arc = true)
        assertEquals(GPoint(blocker.midX, blocker.minY), a.end)
        // The curve arrives from the waiting task's side (right), so the wings trail to the right of the tip.
        assertTrue(a.wingA.x > a.end.x && a.wingB.x > a.end.x, "arc wings trail behind the tip")
        // A straight tip's wings lie back along the line, away from the blocker.
        assertTrue(l.wingA.x > l.end.x && l.wingB.x > l.end.x)
    }

    @Test fun bandLabelsAndSeparatorsFollowTheBands() {
        val v = TaskGraphView(
            nodes = listOf(node(1, 0, 0), node(2, 0, 1), node(3, 1, 2)),
            bands = listOf(GraphBand("urgent", 0, 0, 1), GraphBand("normal", 1, 2, 2)),
            landed_count = 2,
        )
        val g = TaskGraphGeometry.of(v)
        assertTrue(g.hasLanded)
        val l0 = g.bandLabelRect(v.bands[0])
        val l1 = g.bandLabelRect(v.bands[1])
        assertTrue(l0.maxY <= g.cardRect(0, 0).minY)
        assertTrue(l1.maxY <= g.cardRect(0, 1).minY)
        assertTrue(l1.minY >= g.cardRect(0, 0).maxY, "the label sits in the gap below the previous lane")
        val sep = g.bandSeparatorY(v.bands[1])
        assertTrue(sep > g.cardRect(0, 0).maxY && sep < l1.minY)
    }

    @Test fun landedCellTrailsTheLastSlot() {
        val v = fixture().copy(landed_count = 3)
        val g = TaskGraphGeometry.of(v)
        val cell = g.landedRect()
        assertTrue(cell.minX > g.cardRect(3, 0).maxX)
        assertEquals(TaskGraphGeometry.HEADING_HEIGHT, cell.height)
        assertTrue(GRect(0.0, 0.0, g.canvasWidth, g.canvasHeight).contains(cell))
        assertFalse(TaskGraphGeometry.of(fixture()).hasLanded)
    }

    @Test fun headingRowHoldsTheIconAboveTheText() {
        val g = TaskGraphGeometry.of(fixture())
        assertEquals(
            TaskGraphGeometry.HEADING_ICON_HEIGHT + TaskGraphGeometry.HEADING_ICON_GAP + TaskGraphGeometry.HEADING_TEXT_HEIGHT,
            TaskGraphGeometry.HEADING_HEIGHT,
        )
        assertTrue(TaskGraphGeometry.HEADING_HEIGHT > 22.0)
        assertTrue(g.cardRect(0, 0).minY >= g.zoneRect(0, 0).maxY)
    }

    @Test fun zoneRectsCoverTheirSlots() {
        val g = TaskGraphGeometry.of(fixture())
        val z = g.zoneRect(1, 2)
        assertEquals(g.cardRect(1, 0).minX, z.minX)
        assertEquals(g.cardRect(2, 0).maxX, z.maxX)
        assertTrue(z.maxY <= g.cardRect(1, 0).minY)
        assertTrue(g.separatorX(1) < z.minX)
        assertTrue(g.separatorX(1) > g.cardRect(0, 0).maxX)
    }

    @Test fun miniGraphUsesXsCardsAndFitsTwoLanesInItsFixedHeight() {
        val v = fixture()
        val g = TaskGraphGeometry.of(v, 0.75, false, 1.0, TaskCardSize.XS)
        assertEquals(TaskCardSize.XS.width, g.cardWidth)
        assertEquals(TaskCardSize.XS.height, g.cardHeight)
        for (n in v.nodes) assertTrue(g.cardRect(n).maxY <= 180.0)
        assertEquals(listOf(false, true), g.edges(v.copy(edges = listOf(GraphEdge(from = 1, to = 3), GraphEdge(from = 1, to = 2, kind = "hold")))).map { it.isHold })
        assertTrue(g.slotOffset(3) > g.slotOffset(0))
        assertTrue(g.cardRect(3, 0).minX > g.cardRect(0, 0).minX)
        assertTrue(g.cardRect(3, 1).minY > g.cardRect(3, 0).minY)
        assertTrue(g.cardRect(0, 0).minX >= 0)
        assertEquals(2, g.edges(v).size)
        assertTrue(g.canvasHeight > 0)
    }

    @Test fun statusMapsToTone() {
        assertEquals(GraphTone.Running, GraphTone.of("running"))
        assertEquals(GraphTone.Waiting, GraphTone.of("waiting"))
        assertEquals(GraphTone.Problem, GraphTone.of("problem"))
        assertEquals(GraphTone.Done, GraphTone.of("done"))
    }

    @Test fun openingSlotIsTheFirstRunningCardElseAfterQueued() {
        assertEquals(0, fixture().openingSlot())
        val v = fixture().copy(nodes = listOf(node(1, 0, 0, "waiting"), node(2, 2, 0, "waiting")))
        assertEquals(2, v.openingSlot())
    }

    @Test fun modelKeepsTheLatestGraphAndDropsAnotherProjects() {
        val m = MonitorModel()
        m.apply(View(task_graph = fixture()))
        assertEquals(fixture(), m.taskGraph)
        m.apply(View(task_graph = fixture().copy(project = "other")))
        assertEquals(fixture(), m.taskGraph)
    }

    @Test fun scaleDoublesTheCardRects() {
        val one = TaskGraphGeometry.of(fixture())
        val two = TaskGraphGeometry.of(fixture(), scale = 2.0)
        assertEquals(one.cardRect(0, 0).width * 2, two.cardRect(0, 0).width)
        assertEquals(one.cardRect(0, 0).height * 2, two.cardRect(0, 0).height)
        // The gaps between cards do not scale.
        assertEquals(12.0, two.cardRect(1, 0).minX - two.cardRect(0, 0).maxX)
        assertEquals(20.0, two.cardRect(0, 1).minY - two.cardRect(0, 0).maxY)
        val canvas = GRect(0.0, 0.0, two.canvasWidth, two.canvasHeight)
        for (n in fixture().nodes) assertTrue(canvas.contains(two.cardRect(n)))
    }

    @Test fun scaleStepsStopAtTheEnds() {
        assertEquals(listOf(0.75, 1.0, 1.25, 1.5, 2.0, 2.5, 3.0), TaskGraphGeometry.SCALES)
        assertEquals(1.25, TaskGraphGeometry.biggerScale(1.0))
        assertEquals(0.75, TaskGraphGeometry.smallerScale(1.0))
        assertEquals(3.0, TaskGraphGeometry.biggerScale(3.0))
        assertEquals(0.75, TaskGraphGeometry.smallerScale(0.75))
        assertEquals(2.0, TaskGraphGeometry.snapScale(1.9))
    }

    @Test fun biggerCardsShowMoreText() {
        fun text(s: Double) = TaskGraphGeometry(1, 1, scale = s).cardText
        assertEquals(GraphCardText(1, 0, false), text(1.0))
        assertTrue(text(1.25).titleLines > text(1.0).titleLines)
        assertTrue(text(2.0).statusLines > 0 && !text(2.0).projectLine)
        assertTrue(text(3.0).projectLine)
    }

    @Test fun verticalSwapsTheAxes() {
        val g = TaskGraphGeometry.of(fixture(), vertical = true)
        // Slots run down, Queued (slot 0) at the top; lanes run across.
        assertTrue(g.cardRect(1, 0).minY > g.cardRect(0, 0).maxY)
        assertEquals(g.cardRect(0, 0).minY, g.cardRect(0, 1).minY)
        assertTrue(g.cardRect(0, 1).minX > g.cardRect(0, 0).maxX)
        // Zone headings on the left, the Landed cell below the last slot.
        val queued = g.zoneRect(0, 0)
        assertTrue(queued.maxX <= g.cardRect(0, 0).minX)
        assertEquals(g.cardRect(0, 0).minY, queued.minY)
        assertTrue(g.landedRect().minY >= g.cardRect(3, 0).maxY)
        assertTrue(g.zoneRect(1, 2).minY > queued.maxY)
        val canvas = GRect(0.0, 0.0, g.canvasWidth, g.canvasHeight)
        for (n in fixture().nodes) assertTrue(canvas.contains(g.cardRect(n)), "${n.key} outside the canvas")
        val withLanded = TaskGraphGeometry(4, 2, hasLanded = true, vertical = true)
        assertTrue(GRect(0.0, 0.0, withLanded.canvasWidth, withLanded.canvasHeight).contains(withLanded.landedRect()))
        // Band labels sit above their columns.
        val band = GraphBand(priority = "normal", first_lane = 1, count = 1)
        assertEquals(g.cardRect(0, 1).minX, g.bandLabelRect(band).minX)
        assertTrue(g.bandLabelRect(band).maxY <= g.cardRect(0, 1).minY)
    }

    @Test fun verticalEdgesEndOnTheNeededCardsTopEdge() {
        val g = TaskGraphGeometry(4, 2, scale = 1.0, vertical = true)
        // The needed task (a) is below the waiting one (c): the arrow leaves c's bottom and ends on a's top.
        val a = g.cardRect(2, 0)
        val c = g.cardRect(0, 0)
        val straight = g.edge(a, c, arc = false)
        assertNull(straight.control)
        assertEquals(GPoint(c.midX, c.maxY), straight.start)
        assertEquals(GPoint(a.midX, a.minY), straight.end)
        // The head points down: both wings are above the tip.
        assertTrue(straight.wingA.y < straight.end.y && straight.wingB.y < straight.end.y)
        // An arc bows to the left and ends on the needed card's left side.
        val b = g.cardRect(1, 0)
        val arc = g.edge(a, b, arc = true)
        assertTrue(arc.control!!.x < a.minX, "the arc bows left")
        assertEquals(GPoint(a.minX, a.midY), arc.end)
        assertEquals(GPoint(b.minX, b.midY), arc.start)
    }

    /** Task #2173: the text column ends above the bar block at every size and title length. */
    @Test fun cardTextColumnEndsAboveTheBarBlock() {
        for (scale in listOf(1.0, 1.5, 2.0, 3.0)) for (titleLines in listOf(1, 5)) for (hasStatus in listOf(true, false)) {
            val hasCount = scale >= TaskGraphGeometry.COUNT_FROM_SCALE
            val l = TaskGraphGeometry.cardLayout(scale, titleLines, hasStatus, hasCount)
            val block = TaskGraphGeometry.barBlockHeight(scale, hasCount)
            val blockTop = TaskGraphGeometry.CARD_HEIGHT * scale - block
            assertTrue(TaskGraphGeometry.CARD_TOP_PAD + l.textHeight <= blockTop, "scale $scale title $titleLines")
            assertTrue(block >= (if (hasCount) TaskGraphGeometry.COUNT_LINE_HEIGHT else 0.0) + TaskGraphGeometry.BAR_HEIGHT * scale)
            assertTrue(l.titleLines >= 0)
        }
    }

    /** Task #2214: the same cases as the Swift card-fit tests: fixed gaps, arc top, padding under the bar. */
    @Test fun gapsAreFixedAtEverySizeAndAnArcStaysInTheGap() {
        for (scale in TaskGraphGeometry.SCALES) for (vertical in listOf(false, true)) {
            val g = TaskGraphGeometry.of(fixture(), scale, vertical)
            val a = g.cardRect(0, 0)
            val slotGap = if (vertical) g.cardRect(1, 0).minY - a.maxY else g.cardRect(1, 0).minX - a.maxX
            val laneGap = if (vertical) g.cardRect(0, 1).minX - a.maxX else g.cardRect(0, 1).minY - a.maxY
            // A vertical row is at least as tall as the stacked zone heading (#2174), as in the Swift
            // test: there the slot gap is 12 only when the card is the taller of the two.
            if (!vertical || g.cardHeight >= g.headingBlockHeight) assertEquals(12.0, slotGap, 0.001, "scale $scale vertical $vertical")
            else assertEquals(g.headingBlockHeight - g.cardHeight + 12.0, slotGap, 0.001, "scale $scale vertical $vertical")
            assertEquals(20.0, laneGap, 0.001, "scale $scale vertical $vertical")
            val arc = g.edge(g.cardRect(0, 0), g.cardRect(1, 0), arc = true)
            val c = arc.control!!
            // A quadratic's top is halfway to the control point from the ends, which lie on the lane's edge.
            val top = if (vertical) (arc.start.x + c.x) / 2 else (arc.start.y + c.y) / 2
            val lane = if (vertical) a.minX else a.minY
            assertTrue(lane - top <= 14.0 + 0.001, "scale $scale: arc top ${lane - top} above its lane")
        }
    }

    @Test fun barPaddingIsFiveAtEverySizeAndTheTitleMayDropToNoLines() {
        for (scale in TaskGraphGeometry.SCALES) for (hasCount in listOf(false, true)) {
            val block = TaskGraphGeometry.barBlockHeight(scale, hasCount)
            assertEquals((if (hasCount) 12.0 else 0.0) + 4.0 * scale + 5.0, block, 0.001, "scale $scale")
        }
        assertEquals(0, TaskGraphGeometry.cardLayout(0.75, 3, true, false).titleLines)
        assertEquals(1, TaskGraphGeometry.cardLayout(1.0, 3, true, false).titleLines)
    }

    /** Task #2174: the same cases as the Swift geometry test of the stacked zone headings. */
    @Test fun verticalHeadingsHoldTheStackedHeadingAtEveryScaleAndZoom() {
        val view = fixture().copy(landed_count = 10)
        for (scale in TaskGraphGeometry.SCALES) for (zoom in listOf(1.0, 1.5)) {
            val g = TaskGraphGeometry.of(view, scale, vertical = true, textZoom = zoom)
            val full = TaskGraphGeometry.HEADING_HEIGHT * zoom
            val rects = view.zones.map { g.zoneRect(it.first_slot, it.last_slot) } + g.landedRect()
            for (r in rects) assertTrue(r.height >= full - 0.001, "scale $scale zoom $zoom")
            assertEquals(full, g.landedRect().height, 0.001)
            for (i in rects.indices) for (j in rects.indices) if (i < j) {
                val a = rects[i]; val b = rects[j]
                assertFalse(a.minX < b.maxX && b.minX < a.maxX && a.minY < b.maxY && b.minY < a.maxY, "scale $scale zoom $zoom: $i meets $j")
            }
            assertTrue(g.cardRect(0, 0).minX >= g.zoneRect(0, 0).maxX)
        }
    }

    @Test fun pinnedHeadingOffsetFollowsOnlyTheFreeAxis() {
        val m = TaskGraphGeometry.MARGIN
        val col = TaskGraphGeometry.of(fixture(), 1.0, vertical = true)
        assertEquals(GPoint(m, m + 80.0), col.pinnedHeadingOrigin(120.0, 80.0))
        assertEquals(GPoint(0.0, -80.0), col.pinnedShift(120.0, 80.0, headings = true))
        val row = TaskGraphGeometry.of(fixture(), 1.0, vertical = false)
        assertEquals(GPoint(m + 120.0, m), row.pinnedHeadingOrigin(120.0, 80.0))
        assertEquals(GPoint(-120.0, 0.0), row.pinnedShift(120.0, 80.0, headings = true))
    }

    @Test fun pinnedBandLabelOffsetFollowsTheOtherAxis() {
        val m = TaskGraphGeometry.MARGIN
        val col = TaskGraphGeometry.of(fixture(), 1.0, vertical = true)
        assertEquals(GPoint(m + 120.0, m), col.pinnedBandLabelOrigin(120.0, 80.0))
        assertEquals(GPoint(-120.0, 0.0), col.pinnedShift(120.0, 80.0, headings = false))
        val row = TaskGraphGeometry.of(fixture(), 1.0, vertical = false)
        assertEquals(GPoint(m, m + 80.0), row.pinnedBandLabelOrigin(120.0, 80.0))
        assertEquals(GPoint(0.0, -80.0), row.pinnedShift(120.0, 80.0, headings = false))
    }

    /** Task #2757: a board view, two strips of lanes (a cluster of two, a pool of one), sharing three slots. */
    private fun board() = TaskGraphView(
        nodes = listOf(node(1, 0, 0), node(2, 1, 1), node(3, 2, 2), node(4, 0, 2)),
        zones = listOf(zone("Queued", 0, 2)),
        groups = listOf(
            GraphGroup(label = "#1 · 3", first_lane = 0, last_lane = 1, count = 3, kind = "cluster"),
            GraphGroup(label = "mason", first_lane = 2, last_lane = 2, count = 1, kind = "pool"),
        ),
        layout = "board",
    )

    @Test fun boardWidthIsTheGutterPlusTheSharedSlotsNotOneSlotPerCard() {
        val g = TaskGraphGeometry.of(board())
        assertEquals(TaskGraphGeometry.GROUP_GUTTER_WIDTH, g.groupGutter)
        val slots = 3
        val expect = TaskGraphGeometry.MARGIN * 2 + g.groupGutter + slots * g.cardWidth + (slots - 1) * TaskGraphGeometry.SLOT_GAP
        assertEquals(expect, g.canvasWidth, 0.001)
        assertEquals(3, g.laneCount)
        assertTrue(g.cardRect(0, 0).minX >= TaskGraphGeometry.MARGIN + g.groupGutter)
    }

    @Test fun groupLabelsSitInTheGutterBesideTheirLanes() {
        val v = board()
        val g = TaskGraphGeometry.of(v)
        val a = g.groupLabelRect(v.groups[0])
        assertEquals(g.cardRect(0, 0).minY, a.minY, 0.001)
        assertEquals(g.cardRect(0, 1).maxY, a.maxY, 0.001)
        assertTrue(a.maxX <= g.cardRect(0, 0).minX)
        assertEquals(g.cardRect(0, 2).minY, g.groupLabelRect(v.groups[1]).minY, 0.001)
        assertTrue(g.groupRule(v.groups[1]).minY < g.cardRect(0, 2).minY)
        val t = TaskGraphGeometry.of(v, vertical = true)
        assertEquals(TaskGraphGeometry.GROUP_HEADER_HEIGHT, t.groupGutter)
        assertTrue(t.groupLabelRect(v.groups[0]).maxY <= t.cardRect(0, 0).minY)
        assertEquals(TaskGraphGeometry.MARGIN + TaskGraphGeometry.GROUP_HEADER_HEIGHT, t.bandStripExtent)
    }


    /** Two priority bands over the board's two strips (#3082). */
    private fun bandedBoard() = board().copy(bands = listOf(
        GraphBand(priority = "high", first_lane = 0, last_lane = 1, count = 3),
        GraphBand(priority = "normal", first_lane = 2, last_lane = 2, count = 1),
    ))

    @Test fun bandLabelsSitOutsideGroupLabels() {
        val v = bandedBoard()
        for (vertical in listOf(false, true)) {
            val g = TaskGraphGeometry.of(v, vertical = vertical)
            for (b in v.bands) {
                val br = g.bandLabelRect(b)
                for (grp in v.groups.filter { it.first_lane >= b.first_lane && it.last_lane <= b.last_lane }) {
                    val gr = g.groupLabelRect(grp)
                    if (vertical) assertTrue(br.maxY <= gr.minY) else assertTrue(br.maxX <= gr.minX)
                }
            }
        }
    }

    @Test fun bandRulesSpanTheGutterAndGroupRulesDoNot() {
        val v = bandedBoard()
        for (vertical in listOf(false, true)) {
            val g = TaskGraphGeometry.of(v, vertical = vertical)
            val band = g.bandRule(v.bands[1])
            val group = g.groupRule(v.groups[1])
            if (vertical) {
                assertEquals(TaskGraphGeometry.MARGIN, band.minY, 0.001)
                assertTrue(group.minY > band.minY)
                assertTrue(band.width > group.width)
            } else {
                assertEquals(TaskGraphGeometry.MARGIN, band.minX, 0.001)
                assertTrue(group.minX > band.minX)
                assertTrue(band.height > group.height)
            }
        }
    }

    @Test fun timelineGeometryIsUnchangedByTheGroupFields() {
        val g = TaskGraphGeometry.of(fixture())
        assertEquals(0.0, g.groupGutter)
        assertEquals(TaskGraphGeometry.MARGIN, g.cardRect(0, 0).minX, 0.001)
        assertEquals(TaskGraphGeometry.MARGIN, TaskGraphGeometry.of(fixture()).slotOffset(0), 0.001)
        assertEquals(TaskGraphGeometry.MARGIN + TaskGraphGeometry.BAND_LABEL_HEIGHT, TaskGraphGeometry.of(fixture(), vertical = true).slotOffset(0), 0.001)
        // Bands present: still a timeline, no gutter.
        val banded = fixture().copy(bands = listOf(GraphBand(priority = "normal", first_lane = 0, last_lane = 1, count = 4)))
        assertEquals(0.0, TaskGraphGeometry.of(banded).groupGutter)
    }

    @Test fun theLayoutChoiceReadsKeptValuesAndFallsBackToAuto() {
        assertEquals(GraphLayoutChoice.Board, GraphLayoutChoice.of("board"))
        assertEquals(GraphLayoutChoice.Auto, GraphLayoutChoice.of(null))
        assertEquals(GraphLayoutChoice.Auto, GraphLayoutChoice.of("nonsense"))
    }

    @Test fun edgesOverTheFinalRectanglesAreTheViewsEdges() {
        val v = fixture()
        for (vertical in listOf(false, true)) {
            val g = TaskGraphGeometry.of(v, 1.0, vertical)
            val rects = v.nodes.associate { it.id to g.cardRect(it) }
            assertEquals(g.edges(v), g.edges(v.edges, rects))
        }
    }
}
