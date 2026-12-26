// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.layout.Column
import androidx.compose.material3.Text
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.ComposeUiTest
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.runComposeUiTest
import androidx.compose.ui.unit.Dp
import mason.MasonTokens
import mason.monitor.*
import mason.v1.Banner
import mason.v1.HeaderView
import mason.v1.View
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

/** Task #3776: banners and the sidebar slide. Offscreen, on a hand-driven clock. */
@OptIn(ExperimentalTestApi::class)
class ChromeMotionTest {
    private val on = Motion(enabled = true)
    private val theme = Theme(dark = false, scale = 1.0)

    private fun note(kind: String, text: String = kind) = Banner(kind = kind, level = "warning", text = text)

    private fun model(vararg banners: Banner) = MonitorModel(MemoryPreferences()).also {
        it.connected = true
        it.header = HeaderView(banners = banners.toList())
    }

    private fun MonitorModel.show(vararg banners: Banner) { header = HeaderView(banners = banners.toList()) }

    private fun ComposeUiTest.settle() = repeat(3) { mainClock.advanceTimeByFrame() }
    private fun ComposeUiTest.half() = mainClock.advanceTimeBy(MasonTokens.motionNormal / 2L)
    private fun ComposeUiTest.finish() { settle(); mainClock.advanceTimeBy(MasonTokens.motionNormal + 200L); settle() }
    private fun ComposeUiTest.count(tag: String) = onAllNodesWithTag(tag).fetchSemanticsNodes().size
    private fun ComposeUiTest.bounds(tag: String) = onNodeWithTag(tag).getUnclippedBoundsInRoot()
    /** How many rows and dividers are in the semantics tree. */
    private fun ComposeUiTest.rows() = (0..3).count { count("banner:$it") == 1 }
    private fun ComposeUiTest.dividers() = (0..3).filter { count("row-divider:$it") == 1 }

    private fun ComposeUiTest.banners(m: MonitorModel, motion: Motion = on) {
        mainClock.autoAdvance = false
        setContent {
            CompositionLocalProvider(LocalTheme provides theme, LocalMotion provides motion) {
                Column {
                    BannersView(m)
                    Text("below", Modifier.testTag("below"))
                }
            }
        }
        settle()
    }

    private fun ComposeUiTest.below() = bounds("below").top

    @Test fun anArrivingBannerSlidesOpen() = runComposeUiTest {
        val m = model(note("a"))
        banners(m)
        val one = below()
        assertEquals(emptyList<Int>(), dividers())
        m.show(note("a"), note("b"))
        settle()
        half()
        val midway = below()
        finish()
        val two = below()
        assertTrue(midway > one && midway < two, "$one < $midway < $two")
        assertEquals(listOf(1), dividers())
    }

    @Test fun aLeavingBannerSlidesShutWithItsLastContent() = runComposeUiTest {
        val m = model(note("a"), note("b"))
        banners(m)
        val two = below()
        m.show(note("b"))
        settle()
        half()
        val midway = below()
        // The first row is still there, and the second still has its line.
        assertEquals(2, count("banner:0"))
        assertEquals(listOf(1), dividers())
        finish()
        val one = below()
        assertTrue(midway > one && midway < two, "$one < $midway < $two")
        assertEquals(1, rows())
        assertEquals(emptyList<Int>(), dividers())
    }

    @Test fun theLastRowsLineGoesWithItAndNoneStaysWhenAllAreGone() = runComposeUiTest {
        val m = model(note("a"), note("b"))
        banners(m)
        m.show(note("a"))
        finish()
        assertEquals(emptyList<Int>(), dividers())
        m.show()
        finish()
        assertEquals(0, rows())
        assertEquals(emptyList<Int>(), dividers())
    }

    @Test fun aChangedTextDoesNotAnimate() = runComposeUiTest {
        val m = model(note("a", "back in ~9 s"), note("b"))
        banners(m)
        val before = below()
        m.show(note("a", "back in ~8 s"), note("b"))
        settle()
        assertEquals(before, below())
        onNodeWithTag("banner:0").assertExists()
        assertEquals(listOf(1), dividers())
    }

    private fun assertAtOnce(motion: Motion) = runComposeUiTest {
        val m = model(note("a"), note("b"))
        banners(m, motion)
        val two = below()
        m.show(note("b"))
        settle()
        assertEquals(1, rows())
        assertEquals(emptyList<Int>(), dividers())
        assertTrue(below() < two)
        m.show(note("a"), note("b"))
        settle()
        assertEquals(two, below())
    }

    @Test fun motionOffChangesAtOnce() = assertAtOnce(Motion())

    @Test fun reducedMotionChangesAtOnce() = assertAtOnce(Motion(enabled = true, reduced = true))

    @Test fun anotherProjectsViewAndTheFirstAfterAReconnectChangeAtOnce() = runComposeUiTest {
        val m = MonitorModel(MemoryPreferences())
        m.connected = true
        fun arrive(project: String, vararg b: Banner) = m.apply(View(header_ = HeaderView(project = project, banners = b.toList())))
        arrive("", note("a"))
        banners(m)
        val one = below()
        m.project = "p"
        arrive("p", note("a"), note("b"))
        settle()
        val two = below()
        assertTrue(two > one)
        finish()
        assertEquals(two, below())
    }

    private fun ComposeUiTest.window(m: MonitorModel, motion: Motion = on) {
        mainClock.autoAdvance = false
        setContent { CompositionLocalProvider(LocalMotion provides motion) { RootView(m, dark = false) } }
        settle()
    }

    @Test fun theSidebarSlidesAtItsOwnWidthAndIsGoneAfterwards() = runComposeUiTest {
        val m = model()
        window(m)
        val full = bounds("main-pane").left
        val pane = bounds("sidebar-pane").let { it.right - it.left }
        m.toggleSidebar()
        settle()
        half()
        val midway = bounds("main-pane").left
        assertTrue(midway > Dp(0f) && midway < full, "0 < $midway < $full")
        assertEquals(pane, bounds("sidebar-pane").let { it.right - it.left })
        finish()
        assertEquals(Dp(0f), bounds("main-pane").left)
        assertEquals(0, count("sidebar:home"))
        m.toggleSidebar()
        settle()
        half()
        val back = bounds("main-pane").left
        assertTrue(back > Dp(0f) && back < full, "0 < $back < $full")
        finish()
        assertEquals(full, bounds("main-pane").left)
    }

    @Test fun theDividerDragIsNotAnimated() = runComposeUiTest {
        val m = model()
        window(m)
        val before = bounds("sidebar-pane").let { it.right - it.left }
        val gap = bounds("main-pane").left - before
        m.setSidebarWidth(m.panelWidth(1.0) + 40)
        mainClock.advanceTimeByFrame()
        val after = bounds("sidebar-pane").let { it.right - it.left }
        assertTrue(after > before)
        assertEquals((after + gap).value, bounds("main-pane").left.value, 0.6f)
    }

    @Test fun theSidebarTogglesAtOnceWithMotionOff() = runComposeUiTest {
        val m = model()
        window(m, Motion(enabled = true, reduced = true))
        m.toggleSidebar()
        settle()
        assertEquals(Dp(0f), bounds("main-pane").left)
        assertEquals(0, count("sidebar:home"))
    }
}
