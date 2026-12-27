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
import androidx.compose.runtime.snapshots.Snapshot
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.layout
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.onEach
import mason.monitor.GPoint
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
 * view, another project, the first view of a new connection, another text size, motion off, too many
 * cards moving or changing size) is replaced at once, in the same frame.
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
    /**
     * How far the last change of card size or orientation has come, 0 to 1 (#3766): one value for the cards' box,
     * the canvas and the scroll. It is 1 when that change was immediate.
     */
    var relay: Animatable<Float, AnimationVector1D> = Animatable(1f)
        private set
    var relaySpec: FiniteAnimationSpec<Float> = snap()
        private set
    /** How a card's text line appears or goes with a change of size. */
    var lineFade: FiniteAnimationSpec<Float> = snap()
        private set
    private var cardFrom = Offset.Zero
    private var canvasFrom = Offset.Zero

    /** The cards' box (width, height) in dp as shown now, on the way to [g]'s. */
    fun cardBox(g: TaskGraphGeometry): Offset {
        val to = Offset(g.cardWidth.toFloat(), g.cardHeight.toFloat())
        val p = relay.value
        return if (p >= 1f) to else cardFrom + (to - cardFrom) * p
    }

    /** The canvas (width, height) in dp: while a change is under way, room for both, so that the scroll is not cut short. */
    fun canvas(g: TaskGraphGeometry): Offset {
        val to = Offset(g.canvasWidth.toFloat(), g.canvasHeight.toFloat())
        return if (relay.value >= 1f) to else Offset(maxOf(to.x, canvasFrom.x), maxOf(to.y, canvasFrom.y))
    }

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
        val relaid = lastGeometry != null && g.relaidFrom(lastGeometry)
        // A new text size is the system's doing and changes at once.
        val rezoomed = lastGeometry != null && g.textZoom != lastGeometry.textZoom
        val shownCard = lastGeometry?.let(::cardBox) ?: Offset.Zero
        val shownCanvas = lastGeometry?.let(::canvas) ?: Offset.Zero
        graph = next
        geometry = g
        this.connection = connection
        this.motion = motion
        if (reset) { generation++; cards.clear() }
        val targets = next.nodes.associate { n -> n.id to g.cardRect(n).let { Offset(it.minX.toFloat(), it.minY.toFloat()) } }
        // A new size or orientation changes every card that stays; otherwise only those with another place.
        val moved = targets.count { (id, t) -> cards[id]?.let { relaid || it.target != t } == true }
        val slide = !reset && !rezoomed && motion.move(moved) > 0
        val fade = !reset && !rezoomed && motion.normal > 0 && (!relaid || slide)
        moveSpec = if (slide) motion.moveSpec(moved) else snap()
        fadeSpec = if (fade) motion.normalSpec() else snap()
        if (reset || relaid) {
            val grow = relaid && slide
            cardFrom = shownCard
            canvasFrom = shownCanvas
            relay = Animatable(if (grow) 0f else 1f)
            relaySpec = if (grow) motion.moveSpec(moved) else snap()
            lineFade = if (grow && motion.normal > 0) motion.normalSpec() else snap()
        }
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
        val box = if (relay.value >= 1f) null else cardBox(g)
        return cards.mapValues { (_, c) ->
            val p = c.position.value
            GRect(p.x.toDouble(), p.y.toDouble(), box?.x?.toDouble() ?: g.cardWidth, box?.y?.toDouble() ?: g.cardHeight)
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

/** Runs the holder's latest change of size or orientation. */
@Composable
internal fun GraphRelayAnimation(holder: GraphMotion, relay: Animatable<Float, AnimationVector1D>) {
    LaunchedEffect(relay) { if (relay.value < 1f) relay.animateTo(1f, holder.relaySpec) }
}

/** A box of a size in dp that is read at layout, so that a change of it does not recompose. */
private fun Modifier.boxOf(size: () -> Offset) = layout { measurable, _ ->
    val s = size()
    val w = s.x.dp.roundToPx()
    val h = s.y.dp.roundToPx()
    val placeable = measurable.measure(Constraints.fixed(w, h))
    layout(w, h) { placeable.place(0, 0) }
}

internal fun Modifier.graphCardBox(holder: GraphMotion, g: TaskGraphGeometry) = boxOf { holder.cardBox(g) }

internal fun Modifier.graphCanvasBox(holder: GraphMotion, g: TaskGraphGeometry) = boxOf { holder.canvas(g) }

/** A change of scroll that goes with a change of size or orientation, in dp: (sideways, down). */
internal class AnchorMove(val start: GPoint, val end: GPoint)

/** Remembers the geometry last drawn, and says where the scroll goes when the cards are laid out anew. */
internal class AnchorKeeper {
    private var last: TaskGraphGeometry? = null
    private var move: AnchorMove? = null

    /** The move for the latest relayout up to [g]; null before the first one. [scroll] is read only for a new one. */
    fun update(g: TaskGraphGeometry, viewportWidth: Double, viewportHeight: Double, scroll: () -> GPoint): AnchorMove? {
        val from = last
        last = g
        if (from != null && g.relaidFrom(from)) {
            val start = scroll()
            move = AnchorMove(start, g.keptScroll(from, start, viewportWidth, viewportHeight))
        }
        return move
    }
}

/**
 * Keeps the card nearest the scroll origin there when [g] has another card size or orientation (#3766), on the
 * same clock as the cards. [read] and [write] are the (sideways, down) scroll in dp over the canvas.
 */
@Composable
internal fun KeepAnchor(
    holder: GraphMotion,
    g: TaskGraphGeometry,
    viewport: () -> GPoint,
    read: () -> GPoint,
    write: suspend (GPoint) -> Unit,
) {
    val keeper = remember(holder) { AnchorKeeper() }
    // Unobserved: a scroll must not recompose the graph.
    val move = Snapshot.withoutReadObservation {
        val v = viewport()
        keeper.update(g, v.x, v.y, read)
    }
    LaunchedEffect(move) {
        if (move == null) return@LaunchedEffect
        val relay = holder.relay
        snapshotFlow { relay.value }.onEach { p ->
            write(GPoint(move.start.x + (move.end.x - move.start.x) * p, move.start.y + (move.end.y - move.start.y) * p))
        }.first { it >= 1f }
        // The canvas takes its new size in this frame; write again against it.
        withFrameNanos {}
        write(move.end)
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
