// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.GraphEdge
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
        assertEquals(28.0, g.cardRect(0, 1).minY - g.cardRect(0, 0).maxY)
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
        assertEquals(GPoint(a.maxX, a.midY), straight.start)
        assertEquals(GPoint(c.minX, c.midY), straight.end)
        val arc = g.edge(a, b, arc = true)
        assertTrue(arc.control!!.y < a.minY, "the arc rises above the lane")
        assertEquals(a.minY, arc.start.y)
        assertEquals(GPoint(b.midX, b.minY), arc.end)
        assertEquals(2, g.edges(fixture()).size)
    }

    @Test fun backwardsEdgeEndsAtTheNearSide() {
        val g = TaskGraphGeometry(4, 1)
        val left = g.cardRect(0, 0)
        val right = g.cardRect(3, 0)
        val e = g.edge(right, left, arc = false)
        assertEquals(right.minX, e.start.x)
        assertEquals(left.maxX, e.end.x)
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

    @Test fun stripScalesToWidth() {
        val v = fixture()
        for (w in listOf(160.0, 600.0)) {
            val s = TaskGraphStrip.of(v, w)
            val r0 = s.rect(0, 0)
            val r3 = s.rect(3, 1)
            assertTrue(r3.maxX <= w)
            assertTrue(r0.minX >= 0)
            assertTrue(r0.minX < r3.minX)
            assertTrue(r0.minY < r3.minY)
            assertTrue(r3.maxY <= TaskGraphStrip.HEIGHT)
            assertEquals(2, s.segments(v).size)
        }
        assertTrue(TaskGraphStrip.of(v, 600.0).rect(3, 0).minX > TaskGraphStrip.of(v, 160.0).rect(3, 0).minX)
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
}
