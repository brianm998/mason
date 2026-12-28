// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toPixelMap
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.ComposeUiTest
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.runComposeUiTest
import androidx.compose.ui.unit.dp
import mason.MasonTokens
import mason.monitor.*
import mason.v1.*
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

/** Task #3774: progress fills grow smoothly. Offscreen, on a hand-driven clock. */
@OptIn(ExperimentalTestApi::class)
class ProgressMotionTest {
    private val theme = Theme(dark = false, scale = 1.0)
    private val on = Motion(enabled = true)
    private val still = listOf(Motion(), Motion(enabled = true, reduced = true))

    private class Shown(fraction: Float) {
        var fraction by mutableStateOf(fraction)
        var tint by mutableStateOf(Color.Blue)
    }

    private fun ComposeUiTest.settle() = repeat(3) { mainClock.advanceTimeByFrame() }
    private fun ComposeUiTest.halfway() { settle(); mainClock.advanceTimeBy(MasonTokens.motionNormal / 2L) }
    private fun ComposeUiTest.finish() { mainClock.advanceTimeBy(MasonTokens.motionNormal + 100L); settle() }

    /** A bar of one segment with a live tip, black on white. */
    private fun ComposeUiTest.bar(s: Shown, motion: Motion = on) {
        mainClock.autoAdvance = false
        val updated = System.currentTimeMillis()
        setContent {
            CompositionLocalProvider(LocalTheme provides theme, LocalMotion provides motion) {
                Box(Modifier.width(212.dp).background(Color.White)) {
                    val tip = BarTip(s.fraction, updated, 3_600_000)
                    GraphProgressBar(listOf(BarSegment(s.fraction, tip = tip)), Color.Black, 1)
                }
            }
        }
        settle()
    }

    /** The share of the segment's width that is filled, from its bottom row of pixels. */
    private fun ComposeUiTest.filled(): Float {
        val p = onNodeWithTag("graph:card:1:bar:0", useUnmergedTree = true).captureToImage().toPixelMap()
        // The tip is white over the fill, so the fill ends at the last dark pixel.
        return ((0 until p.width).lastOrNull { p[it, p.height - 1].red < 0.1f }?.plus(1) ?: 0).toFloat() / p.width
    }

    private fun ComposeUiTest.tip(): Float =
        onNodeWithTag("graph:tip", useUnmergedTree = true).fetchSemanticsNode().positionInRoot.x

    @Test fun aGrowingBarMovesToItsValueWithItsTip() = runComposeUiTest {
        val s = Shown(0.2f)
        bar(s)
        assertEquals(0.2f, filled(), 0.02f, "the first value is shown at once")
        val start = tip()
        s.fraction = 0.8f
        halfway()
        val midway = filled()
        val midTip = tip()
        assertTrue(midway > 0.22f && midway < 0.78f, "on its way: $midway")
        finish()
        assertEquals(0.8f, filled(), 0.02f)
        assertTrue(midTip > start + 1 && midTip < tip() - 1, "$start < $midTip < ${tip()}")
    }

    @Test fun aShrinkingBarIsSetAtOnce() = runComposeUiTest {
        val s = Shown(0.8f)
        bar(s)
        s.fraction = 0.2f
        settle()
        assertEquals(0.2f, filled(), 0.02f)
        // And it grows from there, not from where it was.
        s.fraction = 0.6f
        halfway()
        assertTrue(filled() > 0.22f && filled() < 0.58f, "on its way: ${filled()}")
    }

    @Test fun withMotionOffOrReducedABarGrowsAtOnce() {
        for (motion in still) runComposeUiTest {
            val s = Shown(0.2f)
            bar(s, motion)
            s.fraction = 0.8f
            settle()
            assertEquals(0.8f, filled(), 0.02f)
        }
    }

    private fun ComposeUiTest.cell(s: Shown, motion: Motion = on) {
        mainClock.autoAdvance = false
        setContent {
            CompositionLocalProvider(LocalTheme provides theme, LocalMotion provides motion) {
                Box(Modifier.background(Color.White).testTag("cell")) {
                    val state = if (s.fraction >= 1f) CellState.FILLED else CellState.PART
                    Cell(state, s.tint, Color.Gray, Modifier.size(40.dp), CellFill.Proportional(s.fraction))
                }
            }
        }
        settle()
    }

    private fun ComposeUiTest.pixel(x: Float): Color {
        val p = onNodeWithTag("cell").captureToImage().toPixelMap()
        return p[(p.width * x).toInt(), p.height / 2]
    }

    @Test fun aCellGrowsToFilledAndShrinksAtOnce() = runComposeUiTest {
        val s = Shown(0.2f)
        cell(s)
        assertEquals(Color.White, pixel(0.9f))
        s.fraction = 1f
        halfway()
        assertEquals(Color.White, pixel(0.9f), "not there yet")
        finish()
        assertEquals(Color.Blue, pixel(0.9f))
        s.fraction = 0.2f
        settle()
        assertEquals(Color.White, pixel(0.9f))
    }

    @Test fun aCellsTintBlendsAndSnapsWithoutMotion() {
        runComposeUiTest {
            val s = Shown(1f)
            cell(s)
            s.tint = Color.Red
            halfway()
            assertTrue(pixel(0.5f) != Color.Blue && pixel(0.5f) != Color.Red, "${pixel(0.5f)}")
            finish()
            assertEquals(Color.Red, pixel(0.5f))
        }
        for (motion in still) runComposeUiTest {
            val s = Shown(0.2f)
            cell(s, motion)
            s.tint = Color.Red
            s.fraction = 1f
            settle()
            assertEquals(Color.Red, pixel(0.9f))
        }
    }

    private fun sidebar(done: Int) = SidebarView(sections = listOf(SidebarSection(state = "testing", rows = listOf(
        TaskRow(id = 1, state = "testing", progress = listOf(ProgressCell(step = "test", state = CellState.PART, done = done, total = 100,
            done_source = ProgressSource.SOURCE_REPORTED, total_source = ProgressSource.SOURCE_REPORTED, run = 1)))))))

    @Test fun aCardAnimatesGrowthButNotTheFirstViewAfterAReconnect() = runComposeUiTest {
        val model = MonitorModel()
        model.apply(View(sidebar = sidebar(20)))
        mainClock.autoAdvance = false
        setContent {
            CompositionLocalProvider(LocalTheme provides theme, LocalMotion provides on) {
                TaskCard(TaskCardContent(id = 1, key = "#1", state = "testing", status = "running"), TaskCardSize.S, model = model)
            }
        }
        settle()
        // The share of the fill: the pixels that differ from the empty track at the segment's right end.
        fun share(): Float {
            val p = onNodeWithTag("graph:card:1:bar:0", useUnmergedTree = true).captureToImage().toPixelMap()
            val track = p[p.width - 1, p.height - 1]
            return (0 until p.width).count { p[it, p.height - 1] != track }.toFloat() / p.width
        }
        model.apply(View(sidebar = sidebar(60)))
        halfway()
        assertTrue(share() > 0.22f && share() < 0.58f, "on its way: ${share()}")
        finish()
        assertEquals(0.6f, share(), 0.02f)
        model.apply(ServerMessage(welcome = Welcome()))
        model.apply(View(sidebar = sidebar(90)))
        settle()
        assertEquals(0.9f, share(), 0.02f)
    }
}
