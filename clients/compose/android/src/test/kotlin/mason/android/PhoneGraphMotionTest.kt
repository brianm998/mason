// SPDX-License-Identifier: GPL-3.0-or-later
package mason.android

import androidx.compose.animation.core.SnapSpec
import androidx.compose.animation.core.TweenSpec
import androidx.compose.ui.geometry.Offset
import mason.MasonTokens
import mason.android.ui.phoneMotion
import mason.monitor.Motion
import mason.monitor.TaskCardSize
import mason.monitor.TaskGraphGeometry
import mason.monitor.ui.GraphMotion
import mason.v1.GraphEdge
import mason.v1.GraphNode
import mason.v1.TaskGraphView
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotSame
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

/** Task #3764: what the phone graph's cards and edges start and end at. No frame is run. */
class PhoneGraphMotionTest {
    private fun node(id: Long, slot: Int, lane: Int = 0) = GraphNode(id = id, slot = slot, lane = lane, status = "running")

    private val before = TaskGraphView(nodes = listOf(node(1, 0), node(2, 1)), edges = listOf(GraphEdge(from = 1, to = 2)))
    /** Card 2 goes to the next lane, and the list is the other way round. */
    private val after = before.copy(nodes = listOf(node(2, 1, lane = 2), node(1, 0)))
    private val on = phoneMotion(1f)

    private fun geometry(v: TaskGraphView, vertical: Boolean = false, scale: Double = 1.0, zoom: Double = 1.0) =
        TaskGraphGeometry.of(v, scale, vertical, zoom, TaskCardSize.fromLegacyScale(scale))

    private fun at(v: TaskGraphView, slot: Int, lane: Int) = geometry(v).cardRect(slot, lane)

    private fun shown(view: TaskGraphView = before, motion: Motion = on) =
        GraphMotion().also { it.update(view, geometry(view), 1, motion) }

    private fun GraphMotion.card(id: Long) = cards().single { it.node.id == id }
    private fun GraphMotion.rect(id: Long) = rects(geometry(before)).getValue(id)

    @Test fun theFirstViewIsAtItsPlaceAndOpaque() {
        val m = shown()
        assertEquals(at(before, 1, 0), m.rect(2))
        assertEquals(1f, m.alpha(2))
        assertTrue(m.moveSpec is SnapSpec<*>)
    }

    @Test fun aCardKeepsItsPositionByIdAndStartsWhereItWas() {
        val m = shown()
        val one = m.card(1).position
        val two = m.card(2).position
        m.update(after, geometry(after), 1, on)
        assertSame(one, m.card(1).position)
        assertSame(two, m.card(2).position)
        assertEquals(at(before, 1, 0), m.rect(2))
        val end = at(after, 1, 2)
        assertEquals(Offset(end.minX.toFloat(), end.minY.toFloat()), m.card(2).target)
        assertEquals(MasonTokens.motionMove, (m.moveSpec as TweenSpec<*>).durationMillis)
        // The edge is drawn from where the cards are shown, not from where they are going.
        val g = geometry(after)
        assertEquals(g.edges(before), m.edgesByAlpha(after.edges, g).getValue(1f))
    }

    @Test fun aNewCardFadesInAtItsPlaceAndARemovedOneLeaves() {
        val m = shown()
        val next = TaskGraphView(nodes = listOf(node(1, 0), node(3, 2)), edges = listOf(GraphEdge(from = 1, to = 3)))
        m.update(next, geometry(next), 1, on)
        assertEquals(0f, m.alpha(3))
        assertEquals(at(next, 2, 0), m.rect(3))
        assertTrue(m.card(2).leaving)
        assertEquals(before.edges, m.leavingEdges)
        m.drop(2)
        assertTrue(m.cards().none { it.node.id == 2L })
        assertEquals(emptyList<GraphEdge>(), m.leavingEdges)
    }

    private fun assertAtOnce(
        m: GraphMotion,
        to: TaskGraphView = after,
        g: TaskGraphGeometry = geometry(to),
        connection: Int = 1,
        motion: Motion = on,
    ) {
        val old = m.card(2).position
        m.update(to, g, connection, motion)
        assertNotSame(old, m.card(2).position)
        assertTrue(m.moveSpec is SnapSpec<*>)
        assertEquals(g.cardRect(to.nodes.first { it.id == 2L }), m.rects(g).getValue(2))
    }

    @Test fun motionOffMovesAtOnce() = assertAtOnce(shown(motion = Motion()), motion = Motion())

    @Test fun animationsTurnedOffInTheSystemMoveAndFadeAtOnce() {
        val off = phoneMotion(0f)
        val next = after.copy(nodes = after.nodes + node(3, 2))
        val m = shown(motion = off)
        assertAtOnce(m, next, motion = off)
        assertEquals(1f, m.alpha(3))
        m.update(before, geometry(before), 1, off)
        assertEquals(listOf(1L, 2L), m.cards().map { it.node.id })
    }

    @Test fun anotherProjectMovesAtOnce() = assertAtOnce(shown(), after.copy(project = "other"))

    @Test fun theFirstViewAfterAReconnectMovesAtOnce() = assertAtOnce(shown(), connection = 2)

    @Test fun anotherOrientationMovesAtOnce() = assertAtOnce(shown(), g = geometry(after, vertical = true))

    @Test fun anotherCardSizeMovesAtOnce() = assertAtOnce(shown(), g = geometry(after, scale = 2.0))

    @Test fun anotherTextSizeMovesAtOnce() = assertAtOnce(shown(), g = geometry(after, zoom = 1.5))

    @Test fun tooManyMovingCardsMoveAtOnce() {
        val many = TaskGraphView(nodes = (1..Motion.MOVE_LIMIT + 1).map { node(it.toLong(), it - 1) })
        assertAtOnce(shown(many), many.copy(nodes = many.nodes.map { it.copy(lane = 1) }))
    }
}
