// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.GraphNode
import mason.v1.TaskGraphView
import kotlin.math.max
import kotlin.math.min
import kotlin.math.sqrt

/**
 * The geometry of the task graph (mirror of the Swift `TaskGraphGeometry`, #2092), from the daemon's
 * `slot`, `lane` and `arc`: no layout decision is made here. Sizes are in dp.
 */

/** What a card's colour says, from the daemon's `status`; anything it does not know is drawn as [Done]. */
enum class GraphTone {
    Running, Waiting, Problem, Done;

    companion object {
        fun of(status: String): GraphTone = when (status) {
            "running" -> Running
            "waiting" -> Waiting
            "problem" -> Problem
            else -> Done
        }
    }
}

data class GPoint(val x: Double, val y: Double)

data class GRect(val x: Double, val y: Double, val width: Double, val height: Double) {
    val minX get() = x
    val minY get() = y
    val maxX get() = x + width
    val maxY get() = y + height
    val midX get() = x + width / 2
    val midY get() = y + height / 2

    fun contains(o: GRect) = o.minX >= minX && o.maxX <= maxX && o.minY >= minY && o.maxY <= maxY
}

/** An edge: a straight line, or a quadratic curve through [control]; the arrowhead tip is [end]. */
data class GraphEdgePath(
    val start: GPoint,
    val end: GPoint,
    val control: GPoint?,
    val wingA: GPoint,
    val wingB: GPoint,
)

data class TaskGraphGeometry(val slotCount: Int, val laneCount: Int) {
    companion object {
        const val CARD_WIDTH = 96.0
        const val CARD_HEIGHT = 44.0
        const val SLOT_GAP = 12.0
        const val LANE_GAP = 28.0
        const val SLOT_PITCH = CARD_WIDTH + SLOT_GAP
        const val LANE_PITCH = CARD_HEIGHT + LANE_GAP
        const val MARGIN = 8.0
        const val HEADING_HEIGHT = 22.0
        const val ARC_RISE = 20.0
        const val ARROW_LENGTH = 8.0
        const val ARROW_HALF_WIDTH = 4.0

        fun of(view: TaskGraphView): TaskGraphGeometry {
            var slots = 0
            var lanes = 0
            for (n in view.nodes) { slots = max(slots, n.slot + 1); lanes = max(lanes, n.lane + 1) }
            for (z in view.zones) slots = max(slots, z.last_slot + 1)
            return TaskGraphGeometry(slots, lanes)
        }

        private fun arrow(start: GPoint, end: GPoint, control: GPoint?, hx: Double, hy: Double): GraphEdgePath {
            val len = max(sqrt(hx * hx + hy * hy), 0.0001)
            val dx = hx / len
            val dy = hy / len
            val bx = end.x - dx * ARROW_LENGTH
            val by = end.y - dy * ARROW_LENGTH
            val nx = -dy
            val ny = dx
            return GraphEdgePath(
                start, end, control,
                GPoint(bx + nx * ARROW_HALF_WIDTH, by + ny * ARROW_HALF_WIDTH),
                GPoint(bx - nx * ARROW_HALF_WIDTH, by - ny * ARROW_HALF_WIDTH),
            )
        }
    }

    private val top get() = MARGIN + HEADING_HEIGHT + ARC_RISE

    fun cardRect(slot: Int, lane: Int) =
        GRect(MARGIN + slot * SLOT_PITCH, top + lane * LANE_PITCH, CARD_WIDTH, CARD_HEIGHT)

    fun cardRect(n: GraphNode) = cardRect(n.slot, n.lane)

    val canvasWidth: Double
        get() = MARGIN * 2 + if (slotCount == 0) 0.0 else slotCount * SLOT_PITCH - SLOT_GAP
    val canvasHeight: Double
        get() = top + (if (laneCount == 0) 0.0 else laneCount * LANE_PITCH - LANE_GAP) + MARGIN

    /** The heading cell of a zone: its slots' width, in the heading row. */
    fun zoneRect(first: Int, last: Int): GRect {
        val a = cardRect(first, 0)
        val b = cardRect(last, 0)
        return GRect(a.minX, MARGIN, b.maxX - a.minX, HEADING_HEIGHT)
    }

    /** The x of the separator between a zone and the slot before it: the middle of the gap. */
    fun separatorX(beforeSlot: Int): Double = cardRect(beforeSlot, 0).minX - SLOT_GAP / 2

    /** The path of an edge from the blocker [from] to the waiting task [to]. */
    fun edge(from: GRect, to: GRect, arc: Boolean): GraphEdgePath {
        if (arc) {
            val s = GPoint(from.midX, from.minY)
            val e = GPoint(to.midX, to.minY)
            val c = GPoint((s.x + e.x) / 2, min(s.y, e.y) - ARC_RISE * 2)
            return arrow(s, e, c, e.x - c.x, e.y - c.y)
        }
        val s: GPoint
        val e: GPoint
        if (from.maxX <= to.minX) {
            s = GPoint(from.maxX, from.midY); e = GPoint(to.minX, to.midY)
        } else if (to.maxX <= from.minX) {
            s = GPoint(from.minX, from.midY); e = GPoint(to.maxX, to.midY)
        } else if (from.maxY <= to.minY) {
            s = GPoint(from.midX, from.maxY); e = GPoint(to.midX, to.minY)
        } else {
            s = GPoint(from.midX, from.minY); e = GPoint(to.midX, to.maxY)
        }
        return arrow(s, e, null, e.x - s.x, e.y - s.y)
    }

    /** The edges of a view that have both ends among its nodes. */
    fun edges(view: TaskGraphView): List<GraphEdgePath> {
        val rects = view.nodes.associate { it.id to cardRect(it) }
        return view.edges.mapNotNull { e ->
            val a = rects[e.from] ?: return@mapNotNull null
            val b = rects[e.to] ?: return@mapNotNull null
            edge(a, b, e.arc)
        }
    }
}

/** The condensed strip on Home: every card a small rect, scaled to a width and a fixed short height. */
data class TaskGraphStrip(val slotCount: Int, val laneCount: Int, val width: Double) {
    companion object {
        const val HEIGHT = 48.0
        const val MAX_NODE_WIDTH = 14.0
        const val MAX_NODE_HEIGHT = 10.0
        const val PAD = 3.0

        fun of(view: TaskGraphView, width: Double): TaskGraphStrip {
            val g = TaskGraphGeometry.of(view)
            return TaskGraphStrip(g.slotCount, g.laneCount, width)
        }
    }

    val nodeWidth: Double
        get() = if (slotCount == 0) MAX_NODE_WIDTH
        else min(MAX_NODE_WIDTH, max(2.0, (width - 2 * PAD) / slotCount - 1))
    val nodeHeight: Double
        get() = if (laneCount == 0) MAX_NODE_HEIGHT
        else min(MAX_NODE_HEIGHT, max(2.0, (HEIGHT - 2 * PAD) / laneCount - 2))

    fun rect(slot: Int, lane: Int): GRect {
        val w = nodeWidth
        val h = nodeHeight
        val spanX = max(width - 2 * PAD - w, 0.0)
        val spanY = max(HEIGHT - 2 * PAD - h, 0.0)
        val x = if (slotCount <= 1) PAD + spanX / 2 else PAD + spanX * slot / (slotCount - 1)
        val y = if (laneCount <= 1) PAD + spanY / 2 else PAD + spanY * lane / (laneCount - 1)
        return GRect(x, y, w, h)
    }

    fun rect(n: GraphNode) = rect(n.slot, n.lane)

    /** Thin edges: a segment between the two rects' centres (an arc is a straight segment here). */
    fun segments(view: TaskGraphView): List<Pair<GPoint, GPoint>> {
        val rects = view.nodes.associate { it.id to rect(it) }
        return view.edges.mapNotNull { e ->
            val a = rects[e.from] ?: return@mapNotNull null
            val b = rects[e.to] ?: return@mapNotNull null
            GPoint(a.midX, a.midY) to GPoint(b.midX, b.midY)
        }
    }
}

/**
 * The slot to bring into view when the page opens: the first running card, else the first card
 * after the Queued zone, else the first card.
 */
fun TaskGraphView.openingSlot(): Int? {
    nodes.filter { it.status == "running" }.minByOrNull { it.slot }?.let { return it.slot }
    zones.firstOrNull { it.title == "Queued" }?.let { q ->
        nodes.filter { it.slot > q.last_slot }.minByOrNull { it.slot }?.let { return it.slot }
    }
    return nodes.minOfOrNull { it.slot }
}
