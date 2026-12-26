// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.test.ComposeUiTest
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performScrollToIndex
import androidx.compose.ui.test.runComposeUiTest
import androidx.compose.ui.test.hasScrollToIndexAction
import androidx.compose.ui.unit.dp
import mason.MasonTokens
import mason.monitor.*
import mason.v1.*
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertTrue

/** Task #3768: the sidebar's rows move and fade. Offscreen, on a hand-driven clock. */
@OptIn(ExperimentalTestApi::class)
class SidebarMotionTest {
    private val theme = Theme(dark = false, scale = 1.0)
    private val on = Motion(enabled = true)

    private fun row(id: Long) = TaskRow(id = id, key = "#$id", title = "Task $id", project = "mason", state = "queued")
    private fun view(vararg ids: Long) = SidebarView(
        sections = listOf(SidebarSection(state = "queued", title = "Queued", count = ids.size, rows = ids.map { row(it) })),
    )

    private fun model(vararg ids: Long) = MonitorModel().also { it.sidebar = view(*ids) }

    private fun ComposeUiTest.show(m: MonitorModel, motion: Motion = on) {
        // The rows' time ticks every second for ever: with the clock advancing on its own the test never idles.
        mainClock.autoAdvance = false
        setContent { CompositionLocalProvider(LocalTheme provides theme, LocalMotion provides motion) { SidebarPane(m, 320.dp) } }
        settle()
    }

    private fun ComposeUiTest.settle() = repeat(3) { mainClock.advanceTimeByFrame() }
    private fun ComposeUiTest.finish() { mainClock.advanceTimeBy(MasonTokens.motionMove + MasonTokens.motionNormal + 100L); settle() }
    private fun ComposeUiTest.top(tag: String) = onNodeWithTag(tag).fetchSemanticsNode().positionInRoot.y
    private fun ComposeUiTest.row(id: Int) = top("sidebar-item:r:$id")
    private fun ComposeUiTest.shown(tag: String) = onAllNodesWithTag(tag).fetchSemanticsNodes().isNotEmpty()

    @Test fun aReorderMovesRowsToWhereTheyBelong() = runComposeUiTest {
        val m = model(1, 2)
        show(m)
        val first = row(1)
        val second = row(2)
        m.sidebar = view(2, 1)
        settle()
        assertTrue(row(2) > first + 1, "on its way, not there yet")
        finish()
        assertEquals(first, row(2), 1f)
        assertEquals(second, row(1), 1f)
    }

    @Test fun withMotionOffOrReducedAReorderIsImmediate() {
        for (motion in listOf(Motion(), Motion(enabled = true, reduced = true))) runComposeUiTest {
            val m = model(1, 2)
            show(m, motion)
            val first = row(1)
            m.sidebar = view(2, 1)
            settle()
            assertEquals(first, row(2), 1f)
        }
    }

    @Test fun foldingFadesTheRowsAndSlidesWhatIsBelow() = runComposeUiTest {
        val m = model(1, 2)
        show(m)
        val open = top("sidebar-item:rule")
        val header = top("sidebar-item:h:queued")
        m.setExpanded("queued", false)
        settle()
        val sliding = top("sidebar-item:rule")
        finish()
        assertFalse(shown("sidebar-item:r:1"))
        val closed = top("sidebar-item:rule")
        assertTrue(sliding > closed + 1 && closed < open, "$closed < $sliding, from $open")
        assertEquals(header, top("sidebar-item:h:queued"), 1f)
    }

    @Test fun withMotionOffAFoldIsImmediate() = runComposeUiTest {
        val m = model(1, 2)
        show(m, Motion())
        val first = row(1)
        m.setExpanded("queued", false)
        settle()
        assertFalse(shown("sidebar-item:r:1"))
        // The rule is where the first row was.
        assertEquals(first, top("sidebar-item:rule"), 1f)
    }

    @Test fun searchProjectAndReconnectDoNotAnimate() {
        // A search: the row it leaves is where it ends up at once, and the one it drops is gone.
        runComposeUiTest {
            val m = model(1, 2)
            show(m)
            val first = row(1)
            m.search = m.search.copy(text = "Task 2")
            settle()
            assertEquals(first, row(2), 1f)
            assertFalse(shown("sidebar-item:r:1"))
        }
        // Another project: nothing of the old list stays to fade.
        runComposeUiTest {
            val m = model(1, 2)
            show(m)
            val first = row(1)
            m.project = "star"
            settle()
            assertFalse(shown("sidebar-item:r:1"))
            m.sidebar = view(3)
            settle()
            assertEquals(first, row(3), 1f)
        }
        // The first view after a reconnect.
        runComposeUiTest {
            val m = model(1, 2)
            show(m)
            val first = row(1)
            m.apply(ServerMessage(welcome = Welcome()))
            m.apply(View(sidebar = view(2, 1).copy(project = "")))
            settle()
            assertEquals(first, row(2), 1f)
        }
    }

    @Test fun theRowAtTheTopMovingAwayLeavesTheScrollWhereItWas() = runComposeUiTest {
        val ids = LongArray(40) { it + 1L }
        val m = model(*ids)
        show(m)
        // The header is item 0, so this puts task 5 at the top of the view.
        onNode(hasScrollToIndexAction()).performScrollToIndex(5)
        settle()
        val top = row(5)
        m.sidebar = view(*(ids.filter { it != 5L } + 5L).toLongArray())
        settle()
        finish()
        assertEquals(top, row(6), 1f)
    }
}
