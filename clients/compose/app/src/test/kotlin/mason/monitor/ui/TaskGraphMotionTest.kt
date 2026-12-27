// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.unit.dp
import kotlin.math.abs
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.test.ComposeUiTest
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.runComposeUiTest
import mason.MasonTokens
import mason.monitor.*
import mason.v1.GraphEdge
import mason.v1.GraphNode
import mason.v1.TaskGraphView
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

/** Task #3763: the graph's cards and edges move to their new places. Offscreen, on a hand-driven clock. */
@OptIn(ExperimentalTestApi::class)
class TaskGraphMotionTest {
    private fun node(id: Long, slot: Int, lane: Int = 0, text: String = "text") =
        GraphNode(id = id, key = "#$id", title = "Task $id", slot = slot, lane = lane, status = "running", status_text = text)

    private val before = TaskGraphView(nodes = listOf(node(1, 0), node(2, 1)), edges = listOf(GraphEdge(from = 1, to = 2)))
    /** Card 2 goes to the next lane, and the list is the other way round. */
    private val after = before.copy(nodes = listOf(node(2, 1, lane = 2), node(1, 0)))

    private val theme = Theme(dark = false, scale = 1.0)
    private val on = Motion(enabled = true)

    private class Shown(initial: TaskGraphView) {
        var graph by mutableStateOf(initial)
        var size by mutableStateOf(TaskCardSize.S)
        var vertical by mutableStateOf(false)
        val motion = GraphMotion()
        val opened = mutableListOf<Long>()
        var density = 1f
    }

    private fun ComposeUiTest.show(s: Shown, motion: Motion = on) {
        mainClock.autoAdvance = false
        setContent {
            s.density = LocalDensity.current.density
            CompositionLocalProvider(LocalTheme provides theme, LocalMotion provides motion) {
                TaskGraphCanvas(s.graph, size = s.size, vertical = s.vertical, motion = s.motion) { s.opened += it }
            }
        }
        settle()
    }

    private fun ComposeUiTest.settle() = repeat(3) { mainClock.advanceTimeByFrame() }
    private fun ComposeUiTest.finish() { mainClock.advanceTimeBy(MasonTokens.motionMove + MasonTokens.motionNormal + 100L); settle() }

    private fun ComposeUiTest.card(id: Long) = onNodeWithTag("graph:card:$id").fetchSemanticsNode()
    // The position, not the bounds: the mini graph cuts the bounds off at its edge.
    private fun ComposeUiTest.top(id: Long) = card(id).positionInRoot.y
    private fun ComposeUiTest.count(id: Long) = onAllNodesWithTag("graph:card:$id").fetchSemanticsNodes().size

    private fun geometry(v: TaskGraphView) = TaskGraphGeometry.of(v, 1.0, false, 1.0, TaskCardSize.S)

    @Test fun aCardGlidesAndItsEdgeStaysWithIt() = runComposeUiTest {
        val s = Shown(before)
        show(s)
        val start = top(2)
        assertEquals(geometry(before).cardRect(1, 0).minY.toFloat() * s.density, start, 1f)
        val end = geometry(after).cardRect(1, 2).minY.toFloat() * s.density
        s.graph = after
        settle()
        mainClock.advanceTimeBy(MasonTokens.motionMove / 2L)
        val midway = top(2)
        assertTrue(midway > start + 1 && midway < end - 1, "$start < $midway < $end")
        // The edge is drawn from the rectangles the cards are shown at.
        val g = geometry(after)
        val rects = s.motion.rects(g)
        assertEquals(midway, rects.getValue(2).minY.toFloat() * s.density, 1f)
        val edge = g.edges(after.edges, rects).single()
        val shown = rects.getValue(2)
        assertEquals(shown.minX, edge.start.x, 0.01)
        assertEquals(shown.midY, edge.start.y, 0.01)
        finish()
        assertEquals(end, top(2), 1f)
        assertEquals(g.edges(after), g.edges(after.edges, s.motion.rects(g)))
    }

    @Test fun eachCardKeepsItsOwnStateAfterAReorder() = runComposeUiTest {
        val s = Shown(before)
        show(s)
        val one = card(1).id
        val two = card(2).id
        s.graph = before.copy(nodes = before.nodes.reversed())
        settle()
        assertEquals(one, card(1).id)
        assertEquals(two, card(2).id)
    }

    @Test fun aNewCardStartsAtItsPlaceAndARemovedOneFadesWithoutInput() = runComposeUiTest {
        val s = Shown(before)
        show(s)
        val at = card(2).boundsInRoot
        s.graph = TaskGraphView(nodes = listOf(node(1, 0), node(3, 2)), edges = listOf(GraphEdge(from = 1, to = 3)))
        settle()
        assertEquals(geometry(s.graph).cardRect(2, 0).minX.toFloat() * s.density, card(3).boundsInRoot.left, 1f)
        // Card 2 is still composed, but neither in the semantics tree nor clickable.
        assertEquals(0, count(2))
        assertTrue(s.motion.cards().any { it.node.id == 2L && it.leaving })
        assertEquals(1, s.motion.leavingEdges.size)
        onNodeWithTag("graph:canvas").performTouchInput {
            down(at.center - onNodeWithTag("graph:canvas").fetchSemanticsNode().boundsInRoot.topLeft)
            up()
        }
        settle()
        assertEquals(emptyList<Long>(), s.opened)
        finish()
        assertTrue(s.motion.cards().none { it.node.id == 2L })
        assertEquals(emptyList<GraphEdge>(), s.motion.leavingEdges)
        assertEquals(1f, s.motion.alpha(3))
    }

    @Test fun aChangeOfTextMovesNothing() = runComposeUiTest {
        val s = Shown(before)
        show(s)
        val places = listOf(card(1).boundsInRoot, card(2).boundsInRoot)
        s.graph = before.copy(nodes = listOf(node(1, 0, text = "new"), node(2, 1, text = "newer")))
        repeat(2) { mainClock.advanceTimeByFrame() }
        assertEquals(places, listOf(card(1).boundsInRoot, card(2).boundsInRoot))
    }

    private fun assertMovesAtOnce(motion: Motion, from: TaskGraphView = before, to: TaskGraphView = after) = runComposeUiTest {
        val s = Shown(from)
        show(s, motion)
        s.graph = to
        mainClock.advanceTimeByFrame()
        assertEquals(geometry(to).cardRect(to.nodes.first { it.id == 2L }).minY.toFloat() * s.density, top(2), 1f)
    }

    @Test fun motionOffMovesAtOnce() = assertMovesAtOnce(Motion())

    @Test fun reducedMotionMovesAtOnce() = assertMovesAtOnce(Motion(enabled = true, reduced = true))

    @Test fun anotherProjectMovesAtOnce() = assertMovesAtOnce(on, to = after.copy(project = "other"))

    @Test fun tooManyMovingCardsMoveAtOnce() {
        val many = TaskGraphView(nodes = (1..Motion.MOVE_LIMIT + 1).map { node(it.toLong(), it - 1) })
        assertMovesAtOnce(on, many, many.copy(nodes = many.nodes.map { it.copy(lane = 1) }))
    }

    @Test fun theFirstViewAfterAReconnectMovesAtOnce() {
        val motion = GraphMotion()
        motion.update(before, geometry(before), 1, on)
        motion.update(after, geometry(after), 2, on)
        assertEquals(geometry(after).cardRect(1, 2), motion.rects(geometry(after)).getValue(2))
    }

    @Test fun theMiniGraphsCardsGlideToo() = runComposeUiTest {
        val model = MonitorModel()
        model.taskGraph = before
        var density = 1f
        mainClock.autoAdvance = false
        setContent {
            density = LocalDensity.current.density
            CompositionLocalProvider(LocalTheme provides theme, LocalMotion provides on) { MiniTaskGraph(model) }
        }
        settle()
        val start = top(2)
        model.taskGraph = after
        settle()
        mainClock.advanceTimeBy(MasonTokens.motionMove / 2L)
        val midway = top(2)
        finish()
        assertTrue(midway > start + 1 && midway < top(2) - 1, "$start < $midway < ${top(2)}")
    }

    private fun relaid(size: TaskCardSize, vertical: Boolean) = TaskGraphGeometry.of(before, 1.0, vertical, 1.0, size)

    private fun ComposeUiTest.assertAt(g: TaskGraphGeometry, density: Float) {
        val canvas = onNodeWithTag("graph:canvas").fetchSemanticsNode().positionInRoot
        for (n in before.nodes) {
            val r = g.cardRect(n)
            assertEquals(r.minX.toFloat() * density, card(n.id).positionInRoot.x - canvas.x, 1f)
            assertEquals(r.minY.toFloat() * density, card(n.id).positionInRoot.y - canvas.y, 1f)
            assertEquals(r.width.toFloat() * density, card(n.id).size.width.toFloat(), 1f)
            assertEquals(r.height.toFloat() * density, card(n.id).size.height.toFloat(), 1f)
        }
    }

    private fun assertRelays(size: TaskCardSize, vertical: Boolean, motion: Motion = on) = runComposeUiTest {
        val s = Shown(before)
        show(s, motion)
        val width = card(2).size.width
        s.size = size
        s.vertical = vertical
        val end = relaid(size, vertical)
        if (motion.move == 0) {
            mainClock.advanceTimeByFrame()
            assertAt(end, s.density)
        } else {
            settle()
            mainClock.advanceTimeBy(MasonTokens.motionMove / 2L)
            if (size != TaskCardSize.S) {
                val midway = card(2).size.width
                assertTrue(midway > width && midway < end.cardWidth * s.density, "$width < $midway")
            }
            finish()
            assertAt(end, s.density)
            assertEquals(end.edges(before), end.edges(before.edges, s.motion.rects(end)))
        }
    }

    @Test fun biggerCardsGrowToWhereTheyBelong() = assertRelays(TaskCardSize.L, false)

    @Test fun aRotatedGraphEndsWhereItBelongs() = assertRelays(TaskCardSize.S, true)

    @Test fun reducedMotionResizesAndRotatesAtOnce() {
        val reduced = Motion(enabled = true, reduced = true)
        assertRelays(TaskCardSize.L, false, reduced)
        assertRelays(TaskCardSize.S, true, reduced)
    }

    private val wide = TaskGraphView(nodes = (0..39).map { node(it + 1L, it) })

    /** Scrolls the page to a late card, changes [change], and checks that the same slot is nearest the origin. */
    private fun assertKeepsTheSlot(motion: Motion, change: (MonitorModel) -> Unit) = runComposeUiTest {
        val model = MonitorModel()
        model.taskGraph = wide
        var density = 1f
        setContent {
            density = LocalDensity.current.density
            CompositionLocalProvider(LocalTheme provides theme, LocalMotion provides motion) {
                Box(Modifier.size(500.dp, 400.dp)) { TaskGraphPage(model) }
            }
        }
        /** The slot whose card is nearest where slot 0's card sits in the unscrolled graph. */
        fun nearest(): Int {
            val g = TaskGraphGeometry.of(wide, 1.0, model.graphVertical, 1.0, model.graphSize)
            val title = onNodeWithTag("graph:title-row").fetchSemanticsNode().boundsInRoot
            return wide.nodes.minBy { n ->
                val at = card(n.id).positionInRoot
                if (g.vertical) abs(at.y - (title.bottom + (theme.spacing.value + g.slotOffset(0).toFloat()) * density))
                else abs(at.x - (title.left + g.slotOffset(0).toFloat() * density))
            }.slot
        }
        onNodeWithTag("graph:card:21").performScrollTo()
        waitForIdle()
        val before = nearest()
        assertTrue(before > 0)
        change(model)
        waitForIdle()
        assertEquals(before, nearest())
    }

    @Test fun rotatingKeepsTheSlotAtTheOrigin() {
        assertKeepsTheSlot(on) { it.toggleGraphOrientation() }
        assertKeepsTheSlot(Motion()) { it.toggleGraphOrientation() }
    }

    @Test fun resizingKeepsTheSlotAtTheOrigin() {
        assertKeepsTheSlot(on) { it.stepTaskCardSize("graph", true, MonitorModel.KEY_GRAPH_SCALE, TaskCardSize.S, false) }
        assertKeepsTheSlot(Motion()) { it.stepTaskCardSize("graph", false, MonitorModel.KEY_GRAPH_SCALE, TaskCardSize.S, false) }
    }
}
