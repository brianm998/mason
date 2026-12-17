// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import kotlin.math.max
import kotlin.math.min

/**
 * Task #3057 (mirror of the Swift `CardFade`): a card whose task waits is drawn in its usual
 * background colour at reduced saturation. Pure: the hue and the lightness stay, only the saturation
 * drops, so the card text keeps its contrast.
 */
object CardFade {
    /** The share of the saturation a waiting card keeps. */
    const val KEEP = 0.45

    /** What `TaskRow.waiting_on` says, in words ("" when the task is not waiting). */
    fun phrase(waitingOn: String): String = when (waitingOn) {
        "" -> ""
        "landing" -> "waiting: for another task to land"
        "resource" -> "waiting: for a resource"
        else -> "waiting"
    }

    /** RGB in 0..1 at [KEEP] of its saturation when [waiting], else unchanged. */
    fun fade(r: Double, g: Double, b: Double, waiting: Boolean): Triple<Double, Double, Double> {
        if (!waiting) return Triple(r, g, b)
        val (h, s, l) = hsl(r, g, b)
        return fromHsl(h, s * KEEP, l)
    }

    /** Hue in 0 until 1, saturation and lightness in 0..1. */
    fun hsl(r: Double, g: Double, b: Double): Triple<Double, Double, Double> {
        val mx = max(r, max(g, b))
        val mn = min(r, min(g, b))
        val l = (mx + mn) / 2
        val d = mx - mn
        if (d == 0.0) return Triple(0.0, 0.0, l)
        val s = if (l > 0.5) d / (2 - mx - mn) else d / (mx + mn)
        var h = when (mx) {
            r -> (g - b) / d + (if (g < b) 6 else 0)
            g -> (b - r) / d + 2
            else -> (r - g) / d + 4
        }
        h /= 6
        return Triple(h, s, l)
    }

    fun fromHsl(h: Double, s: Double, l: Double): Triple<Double, Double, Double> {
        if (s == 0.0) return Triple(l, l, l)
        val q = if (l < 0.5) l * (1 + s) else l + s - l * s
        val p = 2 * l - q
        fun channel(tIn: Double): Double {
            var t = tIn
            if (t < 0) t += 1
            if (t > 1) t -= 1
            return when {
                t < 1.0 / 6 -> p + (q - p) * 6 * t
                t < 0.5 -> q
                t < 2.0 / 3 -> p + (q - p) * (2.0 / 3 - t) * 6
                else -> p
            }
        }
        return Triple(channel(h + 1.0 / 3), channel(h), channel(h - 1.0 / 3))
    }
}
