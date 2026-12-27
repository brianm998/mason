// SPDX-License-Identifier: GPL-3.0-or-later
package mason.android

import androidx.compose.animation.core.SnapSpec
import androidx.compose.animation.core.TweenSpec
import androidx.compose.ui.geometry.Offset
import kotlinx.coroutines.runBlocking
import mason.MasonTokens
import mason.android.ui.phoneCanvasScroll
import mason.android.ui.phoneCardLines
import mason.android.ui.phoneMotion
import mason.android.ui.phonePageScroll
import mason.monitor.GPoint
import mason.monitor.Motion
import mason.monitor.TaskCardContent
import mason.monitor.TaskCardLayout
import mason.monitor.ui.AnchorKeeper
import mason.monitor.ui.LineFades
import mason.monitor.TaskCardSize
import mason.monitor.TaskGraphGeometry
import mason.monitor.ui.GraphMotion
import mason.v1.GraphEdge
import mason.v1.GraphNode
import mason.v1.TaskGraphView
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotSame
import org.junit.Assert.assertNull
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

    /** A rotate or a new card size starts where the cards are and ends where [g] puts them. */
    private fun assertSlides(g: TaskGraphGeometry) {
        val old = geometry(before)
        val m = shown()
        val two = m.card(2).position
        m.update(before, g, 1, on)
        assertSame(two, m.card(2).position)
        assertEquals(MasonTokens.motionMove, (m.moveSpec as TweenSpec<*>).durationMillis)
        assertEquals(MasonTokens.motionMove, (m.relaySpec as TweenSpec<*>).durationMillis)
        assertEquals(MasonTokens.motionNormal, (m.lineFade as TweenSpec<*>).durationMillis)
        assertEquals(0f, m.relay.value)
        assertEquals(Offset(old.cardWidth.toFloat(), old.cardHeight.toFloat()), m.cardBox(g))
        assertEquals(old.cardRect(before.nodes[1]), m.rects(old).getValue(2).copy(width = old.cardWidth, height = old.cardHeight))
        assertEquals(maxOf(old.canvasWidth, g.canvasWidth).toFloat(), m.canvas(g).x)
        assertEquals(maxOf(old.canvasHeight, g.canvasHeight).toFloat(), m.canvas(g).y)
        val end = g.cardRect(before.nodes[1])
        assertEquals(Offset(end.minX.toFloat(), end.minY.toFloat()), m.card(2).target)
        runBlocking { m.relay.snapTo(1f) }
        assertEquals(Offset(g.cardWidth.toFloat(), g.cardHeight.toFloat()), m.cardBox(g))
        assertEquals(Offset(g.canvasWidth.toFloat(), g.canvasHeight.toFloat()), m.canvas(g))
    }

    @Test fun anotherOrientationSlidesThere() = assertSlides(geometry(before, vertical = true))

    @Test fun anotherCardSizeGrowsThere() = assertSlides(geometry(before, scale = 2.0))

    private fun assertRelaidAtOnce(g: TaskGraphGeometry, motion: Motion = on, view: TaskGraphView = after) {
        val m = shown(view, motion)
        assertAtOnce(m, view, g, motion = motion)
        assertEquals(1f, m.relay.value)
        assertTrue(m.lineFade is SnapSpec<*>)
        assertEquals(Offset(g.cardWidth.toFloat(), g.cardHeight.toFloat()), m.cardBox(g))
    }

    @Test fun withoutMotionAnotherOrientationAndSizeAreAtOnce() {
        for (motion in listOf(Motion(), Motion(enabled = true, reduced = true), phoneMotion(0f))) {
            assertRelaidAtOnce(geometry(after, vertical = true), motion)
            assertRelaidAtOnce(geometry(after, scale = 2.0), motion)
        }
    }

    @Test fun overTheLimitAnotherSizeIsAtOnceThoughNoCardMoves() {
        val many = TaskGraphView(nodes = (1..Motion.MOVE_LIMIT + 1).map { node(it.toLong(), 0) })
        assertRelaidAtOnce(geometry(many, scale = 2.0), view = many)
    }

    private val wide = TaskGraphView(nodes = (0..30).map { node(it.toLong() + 1, it, it % 3) })

    private fun nearestSlot(g: TaskGraphGeometry, scroll: GPoint): Int {
        val along = if (g.vertical) scroll.y else scroll.x
        return (0..30).minBy { kotlin.math.abs(g.slotOffset(it) - g.slotOffset(0) - along) }
    }

    @Test fun theSlotNearestTheOriginStaysThere() {
        val flat = geometry(wide)
        for (to in listOf(geometry(wide, vertical = true), geometry(wide, scale = 2.0), geometry(wide, scale = 0.75))) {
            for (scroll in listOf(GPoint(0.0, 0.0), GPoint(700.0, 20.0), GPoint(1234.0, 0.0))) {
                val kept = to.keptScroll(flat, scroll)
                assertEquals(nearestSlot(flat, scroll), nearestSlot(to, kept))
                // And back again.
                assertEquals(nearestSlot(flat, scroll), nearestSlot(flat, flat.keptScroll(to, kept)))
            }
            assertEquals(GPoint(0.0, 0.0), to.keptScroll(flat, GPoint(0.0, 0.0)))
        }
        val far = GPoint(1.0e6, 0.0)
        assertEquals(flat.canvasWidth - 300, flat.keptScroll(flat, far, viewportWidth = 300.0).x, 0.001)
    }

    @Test fun theKeeperReadsTheScrollOnlyForARelayout() {
        val keeper = AnchorKeeper()
        var reads = 0
        val read = { reads++; GPoint(500.0, 0.0) }
        val flat = geometry(wide)
        val upright = geometry(wide, vertical = true)
        assertNull(keeper.update(flat, 0.0, 0.0, read))
        assertNull(keeper.update(geometry(wide), 0.0, 0.0, read))
        val move = keeper.update(upright, 0.0, 0.0, read)!!
        assertEquals(upright.keptScroll(flat, GPoint(500.0, 0.0)), move.end)
        assertSame(move, keeper.update(upright, 0.0, 0.0, read))
        assertEquals(1, reads)
    }

    @Test fun theScreenScrollMovesOnlyInsideTheCanvas() {
        assertEquals(0, phoneCanvasScroll(40, 100))
        assertEquals(60, phoneCanvasScroll(160, 100))
        assertEquals(40, phonePageScroll(40, 100, 0))
        assertEquals(350, phonePageScroll(160, 100, 250))
        assertEquals(100, phonePageScroll(160, 100, 0))
    }

    @Test fun onlyAChangeOfSizeFadesALine() {
        val fades = LineFades<Int, String>()
        assertEquals(1f, fades.update("s", listOf(1 to "a"), fade = true).single().alpha.value)
        // Another line at the same size is there at once.
        assertEquals(listOf(1f, 1f), fades.update("s", listOf(1 to "a", 2 to "b"), fade = true).map { it.alpha.value })
        val grown = fades.update("m", listOf(1 to "a", 2 to "b", 3 to "c"), fade = true)
        assertEquals(listOf(1f, 1f, 0f), grown.map { it.alpha.value })
        val shrunk = fades.update("s", listOf(1 to "a"), fade = true)
        assertEquals(listOf(false, true, true), shrunk.map { it.leaving })
        assertEquals("b", shrunk[1].value)
        shrunk.drop(1).forEach { fades.drop(it) }
        assertEquals(1, fades.update("s", listOf(1 to "a"), fade = true).size)
        // Without motion a line goes at once.
        fades.update("m", listOf(1 to "a", 2 to "b"), fade = false)
        assertEquals(1, fades.update("s", listOf(1 to "a"), fade = false).size)
    }

    @Test fun aCardDrawsItsTitleAndActivityByItsSize() {
        val content = TaskCardContent(title = "Title", activity = "doing")
        fun lines(size: TaskCardSize) = phoneCardLines(TaskCardLayout.fit(content, size)).map { it.first }
        assertEquals(emptyList<TaskCardLayout.Line>(), lines(TaskCardSize.XS))
        assertEquals(listOf(TaskCardLayout.Line.TITLE), lines(TaskCardSize.S))
        assertEquals(listOf(TaskCardLayout.Line.TITLE, TaskCardLayout.Line.ACTIVITY), lines(TaskCardSize.M))
    }

    @Test fun anotherTextSizeMovesAtOnce() = assertAtOnce(shown(), g = geometry(after, zoom = 1.5))

    @Test fun tooManyMovingCardsMoveAtOnce() {
        val many = TaskGraphView(nodes = (1..Motion.MOVE_LIMIT + 1).map { node(it.toLong(), it - 1) })
        assertAtOnce(shown(many), many.copy(nodes = many.nodes.map { it.copy(lane = 1) }))
    }
}
