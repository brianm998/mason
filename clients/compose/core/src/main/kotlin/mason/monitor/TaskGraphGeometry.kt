// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.GraphBand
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

    /** The status as a word, for the hover panel. */
    val word: String get() = when (this) {
        Running -> "Running"
        Waiting -> "Waiting"
        Problem -> "Problem"
        Done -> "Done"
    }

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

/**
 * An edge from the waiting task ([start]) to the task it needs: a straight line, or a quadratic
 * curve through [control]; the arrowhead tip is [end], on the blocker's card.
 */
data class GraphEdgePath(
    val start: GPoint,
    val end: GPoint,
    val control: GPoint?,
    val wingA: GPoint,
    val wingB: GPoint,
    /** The daemon's edge kind: "blocker" or "hold" (a file hold, drawn dashed); empty reads as a blocker. */
    val kind: String = "",
) {
    val isHold: Boolean get() = kind == "hold"
}

/** A strip segment: destructures as (from, to); [kind] as in [GraphEdgePath]. */
data class GraphStripSegment(val from: GPoint, val to: GPoint, val kind: String = "") {
    val isHold: Boolean get() = kind == "hold"
}

/** How much text a card of a given size holds: title lines, then status text lines, then a project line. */
data class GraphCardText(val titleLines: Int, val statusLines: Int, val projectLine: Boolean)

/** What of a card's text fits: lines are cut in the order status text, title lines (down to none); the key line (key and project) stays. */
data class GraphCardLayout(val titleLines: Int, val showStatus: Boolean) {
    val textHeight: Double
        get() = TaskGraphGeometry.KEY_LINE_HEIGHT +
            TaskGraphGeometry.TEXT_LINE_HEIGHT * (titleLines + (if (showStatus) 1 else 0))
}

data class TaskGraphGeometry(
    val slotCount: Int,
    val laneCount: Int,
    val hasLanded: Boolean = false,
    /** Card size factor, one of [SCALES]; gaps and heading sizes do not change. */
    val scale: Double = 1.0,
    /** The transpose: slots run down (Queued at the top), lanes run across, headings on the left. */
    val vertical: Boolean = false,
    /** The text zoom (the theme's scale): the heading icon, text and column grow with it. */
    val textZoom: Double = 1.0,
    /** The shared task card's size (#2217); when given, the card's box comes from it and [scale] is ignored for the card. */
    val size: TaskCardSize? = null,
) {
    companion object {
        const val CARD_WIDTH = 96.0
        const val CARD_HEIGHT = 44.0
        const val SLOT_GAP = 12.0
        const val LANE_GAP = 20.0
        const val SLOT_PITCH = CARD_WIDTH + SLOT_GAP
        const val LANE_PITCH = CARD_HEIGHT + LANE_GAP
        const val MARGIN = 8.0
        /** The text of a heading cell: room for two lines, so a name wraps and is never cut. */
        const val HEADING_TEXT_HEIGHT = 34.0
        /** The small state icon above the heading text, and the gap under it. */
        const val HEADING_ICON_HEIGHT = 20.0
        const val HEADING_ICON_GAP = 2.0
        /** The heading row: icon, gap, text line. */
        const val HEADING_HEIGHT = HEADING_ICON_HEIGHT + HEADING_ICON_GAP + HEADING_TEXT_HEIGHT
        /** The width of the heading column when the graph is vertical. */
        const val HEADING_COLUMN_WIDTH = 120.0
        /** How far an arc's highest point is above the top of its lane; less than [LANE_GAP], so an arc stays in the gap. */
        const val ARC_RISE = 14.0
        const val ARROW_LENGTH = 8.0
        const val ARROW_HALF_WIDTH = 4.0
        const val BAND_LABEL_HEIGHT = 14.0
        const val BAND_LABEL_WIDTH = 120.0

        /** The card's inner layout (#2173), equal to the Swift TaskGraphGeometry: text column above the bar block. */
        const val CARD_TOP_PAD = 4.0
        /** The padding under the bar, at every card size. */
        const val CARD_BOTTOM_PAD = 5.0
        const val KEY_LINE_HEIGHT = 13.0
        const val TEXT_LINE_HEIGHT = 13.0
        const val COUNT_LINE_HEIGHT = 11.0
        const val BAR_HEIGHT = 4.0
        const val COUNT_FROM_SCALE = 1.5

        /** The bar block: the count line when shown, 1 dp, the bar, and the padding under it (fixed). */
        fun barBlockHeight(scale: Double, hasCount: Boolean) =
            (if (hasCount) COUNT_LINE_HEIGHT + 1 else 0.0) + BAR_HEIGHT * scale + CARD_BOTTOM_PAD

        /** The room the text column has: the card, less the top padding and the bar block. */
        fun textColumnHeight(scale: Double, hasCount: Boolean) =
            CARD_HEIGHT * scale - CARD_TOP_PAD - barBlockHeight(scale, hasCount)

        /** How many lines a title needs at this scale, estimated at about 5.3 dp a character. */
        fun titleLinesNeeded(title: String, scale: Double): Int {
            val perLine = maxOf(1, ((CARD_WIDTH * scale - 20) / 5.3).toInt())
            return maxOf(1, (title.length + perLine - 1) / perLine)
        }

        fun cardLayout(scale: Double, titleLines: Int, hasStatus: Boolean, hasCount: Boolean): GraphCardLayout {
            // At scale 1 and below the title is one line; larger cards let it wrap.
            var l = GraphCardLayout(if (scale > 1) maxOf(1, titleLines) else 1, hasStatus && scale > 1)
            val room = textColumnHeight(scale, hasCount)
            if (l.textHeight > room) l = l.copy(showStatus = false)
            while (l.titleLines > 0 && l.textHeight > room) l = l.copy(titleLines = l.titleLines - 1)
            return l
        }

        /** The card size steps; the default is 1. */
        val SCALES = listOf(0.75, 1.0, 1.25, 1.5, 2.0, 2.5, 3.0)

        private fun stepIndex(s: Double) = SCALES.indices.minByOrNull { kotlin.math.abs(SCALES[it] - s) } ?: 1
        /** The next bigger step; the biggest stays. */
        fun biggerScale(s: Double): Double = SCALES[min(stepIndex(s) + 1, SCALES.size - 1)]
        /** The next smaller step; the smallest stays. */
        fun smallerScale(s: Double): Double = SCALES[max(stepIndex(s) - 1, 0)]
        /** The nearest step to a stored value. */
        fun snapScale(s: Double): Double = SCALES[stepIndex(s)]

        fun of(view: TaskGraphView, scale: Double = 1.0, vertical: Boolean = false, textZoom: Double = 1.0, size: TaskCardSize? = null): TaskGraphGeometry {
            var slots = 0
            var lanes = 0
            for (n in view.nodes) { slots = max(slots, n.slot + 1); lanes = max(lanes, n.lane + 1) }
            for (z in view.zones) slots = max(slots, z.last_slot + 1)
            return TaskGraphGeometry(slots, lanes, view.landed_count > 0, scale, vertical, textZoom, size)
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

        private fun GPoint.flip() = GPoint(y, x)
        private fun GRect.flip() = GRect(y, x, height, width)
    }

    val cardWidth get() = size?.width ?: (CARD_WIDTH * scale)
    val cardHeight get() = size?.height ?: (CARD_HEIGHT * scale)

    /** What a card of this size shows: bigger cards show more title lines, then status text, then the project. */
    val cardText: GraphCardText
        get() = when {
            scale < 1.25 -> GraphCardText(1, 0, false)
            scale < 1.5 -> GraphCardText(2, 0, false)
            scale < 2.0 -> GraphCardText(3, 0, false)
            scale < 2.5 -> GraphCardText(3, 2, false)
            else -> GraphCardText(3, 2, true)
        }

    /** The stacked heading (icon, gap, two text lines) at this text zoom, and the heading column's width. */
    val headingBlockHeight get() = HEADING_HEIGHT * textZoom
    val headingColumnWidth get() = HEADING_COLUMN_WIDTH * textZoom

    /** The distance between two slots' cards along the slot axis. */
    private val slotPitch get() = if (vertical) max(cardHeight, headingBlockHeight) + SLOT_GAP else cardWidth + SLOT_GAP
    private val lanePitch get() = if (vertical) cardWidth + LANE_GAP else cardHeight + LANE_GAP
    /** Where the lanes start across the slot axis: under the heading row, or right of the heading column. */
    private val laneOrigin get() =
        if (vertical) MARGIN + headingColumnWidth + ARC_RISE else MARGIN + headingBlockHeight + ARC_RISE
    /** Where the slots start along the slot axis: the margin, or under the band labels when vertical. */
    private val slotOrigin get() = if (vertical) MARGIN + BAND_LABEL_HEIGHT else MARGIN

    /** The position along the slot axis of a slot's card (x when horizontal, y when vertical). */
    fun slotOffset(slot: Int) = slotOrigin + slot * slotPitch

    fun cardRect(slot: Int, lane: Int): GRect {
        val s = slotOffset(slot)
        val l = laneOrigin + lane * lanePitch
        return if (vertical) GRect(l, s, cardWidth, cardHeight) else GRect(s, l, cardWidth, cardHeight)
    }

    fun cardRect(n: GraphNode) = cardRect(n.slot, n.lane)

    /** The trailing "Landed N >" heading cell: after the last slot (to its right, or below it when vertical). */
    fun landedRect() =
        if (vertical) GRect(MARGIN, slotOffset(slotCount), headingColumnWidth, headingBlockHeight)
        else GRect(slotOffset(slotCount), MARGIN, cardWidth, headingBlockHeight)

    /** The band's label: above its first lane, in the gap, at the left edge (at the top of its column when vertical). */
    fun bandLabelRect(b: GraphBand): GRect {
        if (vertical) return GRect(cardRect(0, b.first_lane).minX, MARGIN, BAND_LABEL_WIDTH, BAND_LABEL_HEIGHT - 1)
        val y = cardRect(0, b.first_lane).minY - BAND_LABEL_HEIGHT
        return GRect(MARGIN, y, BAND_LABEL_WIDTH, BAND_LABEL_HEIGHT - 1)
    }

    /** The y of the separator above a band (drawn for every band but the first); horizontal only. */
    fun bandSeparatorY(b: GraphBand): Double = cardRect(0, b.first_lane).minY - LANE_GAP + 2

    /** The one-pixel rule above (or, vertical, left of) a band, drawn for every band but the first. */
    fun bandRule(b: GraphBand): GRect =
        if (vertical) GRect(cardRect(0, b.first_lane).minX - LANE_GAP + 2, MARGIN, 1.0, canvasHeight - 2 * MARGIN)
        else GRect(MARGIN, bandSeparatorY(b), canvasWidth - 2 * MARGIN, 1.0)

    private val slotExtent: Double
        get() {
            val cards = if (slotCount == 0) 0.0 else slotCount * slotPitch - SLOT_GAP
            val landed = if (!hasLanded) 0.0
            else if (vertical) (if (slotCount == 0) headingBlockHeight else SLOT_GAP + headingBlockHeight)
            else (if (slotCount == 0) cardWidth else slotPitch)
            return cards + landed
        }
    private val laneExtent get() = if (laneCount == 0) 0.0 else laneCount * lanePitch - LANE_GAP

    val canvasWidth: Double
        get() = if (vertical) laneOrigin + laneExtent + MARGIN else MARGIN * 2 + slotExtent
    val canvasHeight: Double
        get() = if (vertical) slotOrigin + slotExtent + MARGIN else laneOrigin + laneExtent + MARGIN

    /** The heading cell of a zone: its slots' extent, in the heading row (the heading column when vertical). */
    fun zoneRect(first: Int, last: Int): GRect {
        val a = cardRect(first, 0)
        val b = cardRect(last, 0)
        return if (vertical) GRect(MARGIN, a.minY, headingColumnWidth, b.minY + max(cardHeight, headingBlockHeight) - a.minY)
        else GRect(a.minX, MARGIN, b.maxX - a.minX, headingBlockHeight)
    }

    /** The x of the separator between a zone and the slot before it: the middle of the gap. Horizontal only. */
    fun separatorX(beforeSlot: Int): Double = cardRect(beforeSlot, 0).minX - SLOT_GAP / 2

    /** The one-pixel rule between a zone and the slot before it (a horizontal rule when vertical). */
    fun zoneRule(beforeSlot: Int): GRect =
        if (vertical) GRect(MARGIN, cardRect(beforeSlot, 0).minY - SLOT_GAP / 2, canvasWidth - 2 * MARGIN, 1.0)
        else GRect(separatorX(beforeSlot), MARGIN, 1.0, canvasHeight - MARGIN)

    /**
     * The path of an edge between the blocker [from] and the waiting task [to]: it leaves the
     * waiting task and the arrowhead's tip is on the blocker's card. Vertical is the transpose.
     */
    fun edge(from: GRect, to: GRect, arc: Boolean): GraphEdgePath {
        if (!vertical) return edgeAcross(from, to, arc)
        val e = edgeAcross(from.flip(), to.flip(), arc)
        return GraphEdgePath(e.start.flip(), e.end.flip(), e.control?.flip(), e.wingA.flip(), e.wingB.flip(), e.kind)
    }

    private fun edgeAcross(from: GRect, to: GRect, arc: Boolean): GraphEdgePath {
        if (arc) {
            val tip = GPoint(from.midX, from.minY)
            val s = GPoint(to.midX, to.minY)
            val c = GPoint((s.x + tip.x) / 2, min(s.y, tip.y) - ARC_RISE * 2)
            return arrow(s, tip, c, tip.x - c.x, tip.y - c.y)
        }
        val tip: GPoint
        val s: GPoint
        if (from.maxX <= to.minX) {
            tip = GPoint(from.maxX, from.midY); s = GPoint(to.minX, to.midY)
        } else if (to.maxX <= from.minX) {
            tip = GPoint(from.minX, from.midY); s = GPoint(to.maxX, to.midY)
        } else if (from.maxY <= to.minY) {
            tip = GPoint(from.midX, from.maxY); s = GPoint(to.midX, to.minY)
        } else {
            tip = GPoint(from.midX, from.minY); s = GPoint(to.midX, to.maxY)
        }
        return arrow(s, tip, null, tip.x - s.x, tip.y - s.y)
    }

    /** The edges of a view that have both ends among its nodes. */
    fun edges(view: TaskGraphView): List<GraphEdgePath> {
        val rects = view.nodes.associate { it.id to cardRect(it) }
        return view.edges.mapNotNull { e ->
            val a = rects[e.from] ?: return@mapNotNull null
            val b = rects[e.to] ?: return@mapNotNull null
            edge(a, b, e.arc).copy(kind = e.kind)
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
    fun segments(view: TaskGraphView): List<GraphStripSegment> {
        val rects = view.nodes.associate { it.id to rect(it) }
        return view.edges.mapNotNull { e ->
            val a = rects[e.from] ?: return@mapNotNull null
            val b = rects[e.to] ?: return@mapNotNull null
            GraphStripSegment(GPoint(a.midX, a.midY), GPoint(b.midX, b.midY), e.kind)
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
