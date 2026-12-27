// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.GraphBand
import mason.v1.GraphEdge
import mason.v1.GraphGroup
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
    /** A diagnosis wait: the failed task retries by itself when the other lands; drawn dotted. */
    val isWait: Boolean get() = kind == "wait"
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
    /**
     * The board layout's gutter for group labels (#2757): the column at the left (horizontal) or the row above the
     * strips (vertical); 0 in the timeline layout, whose band labels sit in the gap above each band.
     */
    val groupGutter: Double = 0.0,
    /**
     * The board layout's own column (horizontal) or row (vertical) for priority band labels, outside the group
     * labels' (#3082); 0 when the view has no bands, and in the timeline, whose band labels sit in the gap above each band.
     */
    val bandGutter: Double = 0.0,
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
        /** The board layout's group gutter: a column (horizontal) or a row (vertical), the Swift monitor's sizes. */
        const val GROUP_GUTTER_WIDTH = 132.0
        /** The board's band label column (horizontal) and row (vertical), outside the group labels'. */
        const val BOARD_BAND_GUTTER_WIDTH = 72.0
        const val BOARD_BAND_HEADER_HEIGHT = 18.0
        /** The thickness of a board band rule, against the group rules' 1. */
        const val BAND_RULE_THICKNESS = 2.0
        const val GROUP_HEADER_HEIGHT = 44.0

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
            for (b in view.bands) lanes = max(lanes, b.last_lane + 1)
            for (g in view.groups) lanes = max(lanes, g.last_lane + 1)
            val board = view.groups.isNotEmpty()
            val gutter = if (!board) 0.0 else if (vertical) GROUP_HEADER_HEIGHT else GROUP_GUTTER_WIDTH
            val bandGutter = if (!board || view.bands.isEmpty()) 0.0 else if (vertical) BOARD_BAND_HEADER_HEIGHT else BOARD_BAND_GUTTER_WIDTH
            return TaskGraphGeometry(slots, lanes, view.landed_count > 0, scale, vertical, textZoom, size, gutter, bandGutter)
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

    val cardWidth get() = size?.width(textZoom) ?: (CARD_WIDTH * scale)
    val cardHeight get() = size?.height(textZoom) ?: (CARD_HEIGHT * scale)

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
    private val slotOrigin get() =
        if (vertical) MARGIN + bandGutter + (if (groupGutter > 0) groupGutter else BAND_LABEL_HEIGHT) else MARGIN + bandGutter + groupGutter

    /** Whether [other] draws the cards at another size or orientation than this. */
    fun relaidFrom(other: TaskGraphGeometry) =
        size != other.size || scale != other.scale || vertical != other.vertical || textZoom != other.textZoom

    /**
     * The scroll, in dp, that keeps the slot and lane nearest the origin of [from] nearest it here, when the card
     * size or the orientation changes (#3766). [scroll] is (sideways, down) over [from]; the answer is the same
     * here. The position is carried as a number of slots and lanes, so the start stays the start. A known
     * viewport ([viewportWidth] or [viewportHeight] above 0) keeps the answer within what can be scrolled.
     */
    fun keptScroll(from: TaskGraphGeometry, scroll: GPoint, viewportWidth: Double = 0.0, viewportHeight: Double = 0.0): GPoint {
        val slots = (if (from.vertical) scroll.y else scroll.x) / from.slotPitch
        val lanes = (if (from.vertical) scroll.x else scroll.y) / from.lanePitch
        val along = slots * slotPitch
        val across = lanes * lanePitch
        fun within(v: Double, canvas: Double, viewport: Double) = if (viewport > 0) min(v, max(0.0, canvas - viewport)) else v
        return GPoint(
            within(if (vertical) across else along, canvasWidth, viewportWidth),
            within(if (vertical) along else across, canvasHeight, viewportHeight),
        )
    }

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
        if (bandGutter > 0) {
            // On a board: its own label column (row), spanning the band's lanes, outside the group labels'.
            val a = cardRect(0, b.first_lane)
            val z = cardRect(0, b.last_lane)
            return if (vertical) GRect(a.minX, MARGIN, z.maxX - a.minX, bandGutter - 1)
            else GRect(MARGIN, a.minY, bandGutter - SLOT_GAP / 2, z.maxY - a.minY)
        }
        if (vertical) return GRect(cardRect(0, b.first_lane).minX, MARGIN, BAND_LABEL_WIDTH, BAND_LABEL_HEIGHT - 1)
        val y = cardRect(0, b.first_lane).minY - BAND_LABEL_HEIGHT
        return GRect(MARGIN, y, BAND_LABEL_WIDTH, BAND_LABEL_HEIGHT - 1)
    }

    /** The label cell of a board group: its lanes' extent, in the gutter at the left (the row above its columns when vertical). */
    fun groupLabelRect(grp: GraphGroup): GRect {
        val a = cardRect(0, grp.first_lane)
        val b = cardRect(0, grp.last_lane)
        return if (vertical) GRect(a.minX, MARGIN + bandGutter, b.maxX - a.minX, groupGutter - SLOT_GAP / 2)
        else GRect(MARGIN + bandGutter, a.minY, groupGutter - SLOT_GAP / 2, b.maxY - a.minY)
    }

    /** The rule above (or, vertical, left of) a board group, drawn for every group but the first. */
    fun groupRule(grp: GraphGroup): GRect {
        val full = ruleBeforeLane(grp.first_lane)
        // It starts at the group label column, after the band labels'.
        return if (vertical) full.copy(y = full.y + bandGutter, height = full.height - bandGutter)
        else full.copy(x = full.x + bandGutter, width = full.width - bandGutter)
    }

    /** The y of the separator above a band (drawn for every band but the first); horizontal only. */
    fun bandSeparatorY(b: GraphBand): Double = cardRect(0, b.first_lane).minY - LANE_GAP + 2

    /** The one-pixel rule above (or, vertical, left of) a band, drawn for every band but the first. */
    fun bandRule(b: GraphBand): GRect {
        val full = ruleBeforeLane(b.first_lane)
        if (bandGutter <= 0) return full
        // On a board: thicker, in the middle of the gap, and across both label columns.
        return if (vertical) full.copy(x = full.x - BAND_RULE_THICKNESS / 2 + 0.5, width = BAND_RULE_THICKNESS)
        else full.copy(y = full.y - BAND_RULE_THICKNESS / 2 + 0.5, height = BAND_RULE_THICKNESS)
    }

    private fun ruleBeforeLane(first: Int): GRect =
        if (vertical) GRect(cardRect(0, first).minX - LANE_GAP + 2, MARGIN, 1.0, canvasHeight - 2 * MARGIN)
        else GRect(MARGIN, cardRect(0, first).minY - LANE_GAP + 2, canvasWidth - 2 * MARGIN, 1.0)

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
        get() = if (vertical) laneOrigin + laneExtent + MARGIN else MARGIN * 2 + bandGutter + groupGutter + slotExtent
    val canvasHeight: Double
        get() = if (vertical) slotOrigin + slotExtent + MARGIN else laneOrigin + laneExtent + MARGIN

    /** How thick the pinned state-label strip is from the canvas edge: the heading column (vertical) or row, with the margin. */
    val headingStripExtent: Double get() = MARGIN + (if (vertical) headingColumnWidth else headingBlockHeight)

    /**
     * How thick the pinned band-label strip is: the label row above the columns (vertical), with the
     * margin. Zero in the horizontal layout, whose labels sit in the gap above each band's first lane
     * and are pinned one by one, each with its own background.
     */
    val bandStripExtent: Double get() = if (vertical) MARGIN + bandGutter + (if (groupGutter > 0) groupGutter else BAND_LABEL_HEIGHT) else 0.0

    /**
     * Where the pinned state labels' first cell sits in canvas coordinates when the graph is scrolled by
     * ([scrollX], [scrollY]): MARGIN plus the scroll offset on the free axis (down for the heading column,
     * sideways for the heading row), none on the other.
     */
    fun pinnedHeadingOrigin(scrollX: Double, scrollY: Double): GPoint =
        if (vertical) GPoint(MARGIN, MARGIN + scrollY) else GPoint(MARGIN + scrollX, MARGIN)

    /** The same for the band labels, which sit on the other edge: the free axis is the other one. */
    fun pinnedBandLabelOrigin(scrollX: Double, scrollY: Double): GPoint =
        if (vertical) GPoint(MARGIN + scrollX, MARGIN) else GPoint(MARGIN, MARGIN + scrollY)

    /** How far a pinned layer's canvas-position cells move on screen: back by the scroll on the layer's free axis only. */
    fun pinnedShift(scrollX: Double, scrollY: Double, headings: Boolean): GPoint =
        if (headings == vertical) GPoint(0.0, -scrollY) else GPoint(-scrollX, 0.0)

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
    fun edges(view: TaskGraphView): List<GraphEdgePath> =
        edges(view.edges, view.nodes.associate { it.id to cardRect(it) })

    /** The same over cards at [rects] (by node id), for cards that are shown somewhere else than [cardRect]. */
    fun edges(edges: List<GraphEdge>, rects: Map<Long, GRect>): List<GraphEdgePath> {
        return edges.mapNotNull { e ->
            val a = rects[e.from] ?: return@mapNotNull null
            val b = rects[e.to] ?: return@mapNotNull null
            edge(a, b, e.arc).copy(kind = e.kind)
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

/** The layout picker's values; [wire] is what `Subscribe.graph_layout` carries (empty is auto). */
enum class GraphLayoutChoice(val wire: String, val title: String) {
    Auto("auto", "Auto"), Timeline("timeline", "Timeline"), Board("board", "Board");

    companion object {
        /** The kept value; auto when none was kept or it is unknown. */
        fun of(wire: String?): GraphLayoutChoice = values().firstOrNull { it.wire == wire } ?: Auto
    }
}
