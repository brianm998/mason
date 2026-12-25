// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.AnimationVector1D
import androidx.compose.animation.core.AnimationVector2D
import androidx.compose.animation.core.FiniteAnimationSpec
import androidx.compose.animation.core.VectorConverter
import androidx.compose.animation.core.snap
import androidx.compose.foundation.layout.offset
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import mason.monitor.GRect
import mason.monitor.GraphEdgePath
import mason.monitor.Motion
import mason.monitor.TaskGraphGeometry
import mason.v1.GraphEdge
import mason.v1.GraphNode
import mason.v1.TaskGraphView

/** A card's place in dp and how opaque it is; a [leaving] card is on its way out. */
internal class GraphCardMotion(var node: GraphNode, var target: Offset, var position: Animatable<Offset, AnimationVector2D>, var alpha: Animatable<Float, AnimationVector1D>) {
    var leaving = false
}

private fun at(target: Offset) = Animatable(target, Offset.VectorConverter)

/**
 * Where the graph's cards are shown (#3763): one position per task id, read by the cards and by the
 * edges so that they stay together. [update] takes each pushed view; what it cannot animate (the first
 * view, another project, the first view of a new connection, another card size or orientation, motion
 * off, too many cards moving) is replaced at once, in the same frame.
 *
 * This source folder is compiled into the desktop app and into the Android app (#3764), each against
 * its own Compose, so it uses only what both have.
 */
internal class GraphMotion {
    private val cards = LinkedHashMap<Long, GraphCardMotion>()
    private var graph: TaskGraphView? = null
    private var geometry: TaskGraphGeometry? = null
    private var connection = 0
    private var motion = Motion()
    private var removed by mutableStateOf(0)

    /** Counts the views that replaced the whole picture: card and label state does not outlive it. */
    var generation = 0
        private set
    /** Counts the updates that move at once. */
    var snaps = 0
        private set
    /** Counts the updates, so that the edge layer draws again after each. */
    var updates = 0
        private set
    var moveSpec: FiniteAnimationSpec<Offset> = snap()
        private set
    var fadeSpec: FiniteAnimationSpec<Float> = snap()
        private set
    /** The edges of leaving cards. */
    var leavingEdges: List<GraphEdge> = emptyList()
        private set

    /** The leaving cards first, so that they lie under the others. */
    fun cards(): List<GraphCardMotion> {
        removed // read: a card that has faded out is dropped from the composition
        val all = graph?.nodes.orEmpty().mapNotNull { cards[it.id] }
        return cards.values.filter { it.leaving } + all
    }

    fun update(next: TaskGraphView, g: TaskGraphGeometry, connection: Int, motion: Motion) {
        val last = graph
        val lastGeometry = geometry
        if (next === last && g == lastGeometry && connection == this.connection && motion == this.motion) return
        val reset = last == null || next.project != last.project || connection != this.connection
        val relaid = lastGeometry == null || g.size != lastGeometry.size || g.scale != lastGeometry.scale ||
            g.vertical != lastGeometry.vertical || g.textZoom != lastGeometry.textZoom
        graph = next
        geometry = g
        this.connection = connection
        this.motion = motion
        if (reset) { generation++; cards.clear() }
        val targets = next.nodes.associate { n -> n.id to g.cardRect(n).let { Offset(it.minX.toFloat(), it.minY.toFloat()) } }
        val moved = targets.count { (id, t) -> cards[id]?.let { it.target != t } == true }
        val slide = !reset && !relaid && motion.move(moved) > 0
        val fade = !reset && !relaid && motion.normal > 0
        moveSpec = if (slide) motion.moveSpec(moved) else snap()
        fadeSpec = if (fade) motion.normalSpec() else snap()
        if (!slide) snaps++
        updates++
        for (n in next.nodes) {
            val t = targets.getValue(n.id)
            val c = cards[n.id]
            if (c == null) {
                cards[n.id] = GraphCardMotion(n, t, at(t), Animatable(if (fade) 0f else 1f))
                continue
            }
            c.node = n
            c.target = t
            c.leaving = false
            if (!slide) c.position = at(t)
            if (!fade) c.alpha = Animatable(1f)
        }
        val gone = cards.keys.filter { it !in targets }
        for (id in gone) if (fade) cards.getValue(id).leaving = true else cards.remove(id)
        val current = next.edges.toSet()
        leavingEdges = (leavingEdges + last?.edges.orEmpty()).distinct()
            .filter { it !in current && (cards[it.from]?.leaving == true || cards[it.to]?.leaving == true) && it.from in cards && it.to in cards }
    }

    /** Drops a card whose fade out has ended. */
    fun drop(id: Long) {
        if (cards[id]?.leaving != true) return
        cards.remove(id)
        leavingEdges = leavingEdges.filter { it.from != id && it.to != id }
        removed++
    }

    /** The cards' rectangles as shown now. Reading it in a draw phase draws again as they move. */
    fun rects(g: TaskGraphGeometry): Map<Long, GRect> {
        removed
        return cards.mapValues { (_, c) ->
            val p = c.position.value
            GRect(p.x.toDouble(), p.y.toDouble(), g.cardWidth, g.cardHeight)
        }
    }

    fun alpha(id: Long): Float = cards[id]?.alpha?.value ?: 0f

    /**
     * The paths to draw now, the leaving cards' edges included, over the cards as shown, grouped by
     * opacity: an edge is as faint as the fainter of its cards. Read it in a draw phase.
     */
    fun edgesByAlpha(edges: List<GraphEdge>, g: TaskGraphGeometry): Map<Float, List<GraphEdgePath>> {
        val rects = rects(g)
        return (leavingEdges + edges).groupBy { minOf(alpha(it.from), alpha(it.to)) }.mapValues { g.edges(it.value, rects) }
    }
}

/**
 * Starts the animations of one card. The card's values are parameters of their own: [GraphCardMotion]
 * changes in place, so passing it whole would let Compose skip this as unchanged.
 */
@Composable
internal fun GraphCardAnimation(
    holder: GraphMotion,
    id: Long,
    position: Animatable<Offset, AnimationVector2D>,
    target: Offset,
    alpha: Animatable<Float, AnimationVector1D>,
    leaving: Boolean,
) {
    LaunchedEffect(position, target) { if (position.value != target) position.animateTo(target, holder.moveSpec) }
    LaunchedEffect(alpha, leaving) {
        val goal = if (leaving) 0f else 1f
        if (alpha.value != goal) alpha.animateTo(goal, holder.fadeSpec)
        if (leaving) holder.drop(id)
    }
}

/** Places a label or a rule at ([x], [y]) dp, sliding there as the cards do. */
@Composable
internal fun glide(holder: GraphMotion, x: Double, y: Double): Modifier {
    val target = Offset(x.toFloat(), y.toFloat())
    val position = remember(holder.snaps) { at(target) }
    LaunchedEffect(position, target) { if (position.value != target) position.animateTo(target, holder.moveSpec) }
    return Modifier.offset { IntOffset(position.value.x.dp.roundToPx(), position.value.y.dp.roundToPx()) }
}

/** Takes every pointer event before the children see it: for a card on its way out. */
internal fun Modifier.noInput() = pointerInput(Unit) {
    awaitPointerEventScope {
        while (true) awaitPointerEvent(PointerEventPass.Initial).changes.forEach { it.consume() }
    }
}

/** [keys] made unique: a repeated one is told apart by how often it came before. */
internal fun <K> distinctKeys(keys: List<K>): List<Pair<K, Int>> {
    val seen = HashMap<K, Int>()
    return keys.map { k -> val n = seen[k] ?: 0; seen[k] = n + 1; k to n }
}
