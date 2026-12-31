// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import kotlin.math.max
import kotlin.math.min

/**
 * Horizontal placement of the pipeline graph (mirror of the Swift GraphLayout): canvas width and
 * the view-only x offset that keeps back-edge curves and labels unclipped and centers the graph.
 * Layout coordinates and the Move op never include this offset.
 */
object GraphLayout {
    const val NODE_W = 170.0
    const val LABEL_REACH = 100.0
    const val BULGE = 70.0
    const val PAD = 60.0
    const val MIN_WIDTH = 700.0

    data class BackEdge(val fromX: Double, val toX: Double, val labeled: Boolean)
    data class Horizontal(val width: Double, val dx: Double, val left: Double, val right: Double)

    fun horizontal(nodeXs: List<Double>, backEdges: List<BackEdge>, viewport: Double): Horizontal {
        var left = nodeXs.minOrNull() ?: 0.0
        var right = (nodeXs.maxOrNull() ?: 0.0) + NODE_W
        for (b in backEdges) {
            left = min(left, min(b.fromX - BULGE, b.toX - BULGE))
            if (b.labeled) left = min(left, b.fromX - LABEL_REACH)
        }
        right = max(right, left)
        val width = max(max(MIN_WIDTH, viewport), right - left + 2 * PAD)
        val dx = max(PAD - left, (width - (right + left)) / 2)
        return Horizontal(width, dx, left, right)
    }

    data class Point(val x: Double, val y: Double)

    /**
     * A sparkline's points in a width x height box: x spread evenly, y scaled by the largest value
     * (0 at the bottom), a flat baseline when every value is 0. Fewer than 2 values: none.
     */
    fun sparkline(values: List<Int>, width: Double, height: Double): List<Point> {
        if (values.size < 2) return emptyList()
        val top = (values.maxOrNull() ?: 0).toDouble()
        val step = width / (values.size - 1)
        return values.mapIndexed { i, v -> Point(step * i, if (top == 0.0) height else height * (1 - v / top)) }
    }

    /**
     * The points of a graph with a fixed scale in a `width` x `height` box: each sample's x is a
     * place from 0 to 1 across the width, its y a value from 0 (the bottom) to [top] (the top),
     * clamped to that range. Unlike [sparkline], a small value stays small.
     */
    fun fixedScale(samples: List<Point>, top: Double, width: Double, height: Double): List<Point> {
        if (top <= 0) return emptyList()
        return samples.map { Point(width * it.x.coerceIn(0.0, 1.0), height * (1 - it.y.coerceIn(0.0, top) / top)) }
    }
}
