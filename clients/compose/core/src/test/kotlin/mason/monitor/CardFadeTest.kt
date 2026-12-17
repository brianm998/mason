// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.GraphNode
import mason.v1.TaskRow
import kotlin.math.abs
import kotlin.math.pow
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertTrue

class CardFadeTest {
    private val colours = listOf(
        Triple(0.18, 0.49, 0.2), Triple(0.98, 0.66, 0.15), Triple(0.78, 0.16, 0.16), Triple(0.42, 0.45, 0.5),
        Triple(0.4, 0.73, 0.42), Triple(1.0, 0.79, 0.16), Triple(0.94, 0.33, 0.31), Triple(0.61, 0.64, 0.69),
    )

    private fun lum(c: Triple<Double, Double, Double>): Double {
        fun f(v: Double) = if (v <= 0.03928) v / 12.92 else ((v + 0.055) / 1.055).pow(2.4)
        return 0.2126 * f(c.first) + 0.7152 * f(c.second) + 0.0722 * f(c.third)
    }

    @Test fun notWaitingIsTheIdentity() {
        for (c in colours) assertEquals(c, CardFade.fade(c.first, c.second, c.third, false))
    }

    @Test fun waitingKeepsHueAndLightnessAndLowersSaturation() {
        for (c in colours) {
            val (h, s, l) = CardFade.hsl(c.first, c.second, c.third)
            val f = CardFade.fade(c.first, c.second, c.third, true)
            val (h2, s2, l2) = CardFade.hsl(f.first, f.second, f.third)
            assertTrue(abs(h - h2) < 0.01, "hue $c")
            assertTrue(abs(l - l2) < 0.01, "lightness $c")
            assertTrue(abs(s * CardFade.KEEP - s2) < 0.01, "saturation $c")
        }
    }

    @Test fun contrastAgainstCardTextIsKept() {
        for (text in listOf(Triple(1.0, 1.0, 1.0), Triple(0.07, 0.07, 0.07))) {
            for (bg in colours) {
                val f = CardFade.fade(bg.first, bg.second, bg.third, true)
                val before = (maxOf(lum(text), lum(bg)) + 0.05) / (minOf(lum(text), lum(bg)) + 0.05)
                val after = (maxOf(lum(text), lum(f)) + 0.05) / (minOf(lum(text), lum(f)) + 0.05)
                assertTrue(after > before * 0.5 && after < before * 2, "contrast $bg: $before -> $after")
            }
        }
    }

    @Test fun contentCopiesWaitingOnFromRowAndNode() {
        val row = TaskRow(id = 4, state = "queued", waiting_on = "landing")
        val c = TaskCardContent.of(row)
        assertEquals("landing", c.waitingOn)
        assertTrue(c.isWaiting)
        assertEquals("waiting: for another task to land", c.waitingPhrase)
        assertEquals("landing", TaskCardContent.of(GraphNode(id = 4, status = "waiting", row = row)).waitingOn)
        assertFalse(TaskCardContent.of(TaskRow(id = 5, state = "queued")).isWaiting)
        assertEquals("waiting: for a resource", CardFade.phrase("resource"))
        assertEquals("waiting", CardFade.phrase("other"))
        assertEquals("", CardFade.phrase(""))
    }
}
