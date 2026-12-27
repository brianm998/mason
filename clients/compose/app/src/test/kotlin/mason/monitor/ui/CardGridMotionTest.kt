// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.ComposeUiTest
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.runComposeUiTest
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import mason.MasonTokens
import mason.monitor.*
import mason.v1.*
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNotEquals

/** Task #3770: the card grids' motion. Offscreen, on a hand-driven clock. */
@OptIn(ExperimentalTestApi::class)
class CardGridMotionTest {
    private val theme = Theme(dark = false, scale = 1.0)
    private val on = Motion(enabled = true)
    private val view = TaskCardGrid.sectionView("queued")
    private val cardWidth = TaskCardSize.M.width.dp

    private fun rows(vararg ids: Long) = ids.map { TaskRow(id = it, key = "#$it", title = "Task $it", state = "queued") }

    private fun model() = MonitorModel(MemoryPreferences().also { it.setString("taskCard.size.$view", "M") }).apply { sidebar = SidebarView() }

    private fun height(id: Long): Dp = (20 + 15 * (id % 3).toInt()).dp

    /** The grid in [width], with cards of uneven heights; [born] gets an id each time a card's state is made. */
    private class Shown(ids: List<TaskRow>, width: Dp) {
        var rows by mutableStateOf(ids)
        var width by mutableStateOf(width)
        val born = mutableListOf<Long>()
    }

    private fun ComposeUiTest.show(s: Shown, m: MonitorModel, motion: Motion) {
        mainClock.autoAdvance = false
        setContent {
            CompositionLocalProvider(LocalTheme provides theme, LocalMotion provides motion) {
                Box(Modifier.width(s.width)) {
                    StageCardGrid(s.rows, m, view, TaskCardGrid.SECTION_DEFAULT) { r, _ ->
                        remember { s.born += r.id }
                        Box(Modifier.size(cardWidth, height(r.id)).testTag("slot:${r.id}"))
                    }
                }
            }
        }
        settle()
    }

    private fun ComposeUiTest.settle() = repeat(3) { mainClock.advanceTimeByFrame() }
    private fun ComposeUiTest.finish() { mainClock.advanceTimeBy(MasonTokens.motionMove + 100L); settle() }
    private fun ComposeUiTest.at(id: Long) = onNodeWithTag("slot:$id").fetchSemanticsNode().positionInRoot
    private fun ComposeUiTest.count(tag: String) = onAllNodesWithTag(tag).fetchSemanticsNodes().size

    @Test fun positionsAreThoseOfRowsInAColumn() = runComposeUiTest {
        val ids = rows(1, 2, 3, 4, 5, 6, 7)
        var width by mutableStateOf(200.dp)
        setContent {
            CompositionLocalProvider(LocalTheme provides theme) {
                Column {
                    Box(Modifier.width(width).testTag("grid")) {
                        StageCardGrid(ids, model(), view, TaskCardGrid.SECTION_DEFAULT) { r, _ ->
                            Box(Modifier.size(cardWidth, height(r.id)).testTag("slot:${r.id}"))
                        }
                    }
                    // What the grid was before: a Row for each line.
                    BoxWithConstraints(Modifier.width(width).testTag("rows")) {
                        val cols = TaskCardGrid.columns(maxWidth.value.toDouble(), TaskCardSize.M)
                        Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(TaskCardGrid.GAP.dp)) {
                            ids.chunked(cols).forEach { line ->
                                Row(horizontalArrangement = Arrangement.spacedBy(TaskCardGrid.GAP.dp), verticalAlignment = Alignment.Top) {
                                    line.forEach { r -> Box(Modifier.size(cardWidth, height(r.id)).testTag("ref:${r.id}")) }
                                }
                            }
                        }
                    }
                }
            }
        }
        val seen = mutableSetOf<Int>()
        for (w in listOf(200, 420, 640, 900, 1800)) {
            width = w.dp
            waitForIdle()
            val grid = onNodeWithTag("grid").fetchSemanticsNode()
            val reference = onNodeWithTag("rows").fetchSemanticsNode()
            assertEquals(reference.size, grid.size, "size at $w")
            for (r in ids) {
                val ref = onNodeWithTag("ref:${r.id}").fetchSemanticsNode().positionInRoot - reference.positionInRoot
                assertEquals(ref, at(r.id) - grid.positionInRoot, "card ${r.id} at $w")
            }
            seen += ids.map { at(it.id).x }.distinct().size
        }
        assertEquals(true, seen.size >= 3, "several column counts: $seen")
    }

    @Test fun aCardSlidesToTheLineAboveAndKeepsItsState() = runComposeUiTest {
        val s = Shown(rows(1, 2, 3), 420.dp) // two columns
        show(s, model(), on)
        val from = at(3)
        val to = at(1).copy(x = at(2).x)
        s.rows = rows(1, 3)
        settle()
        mainClock.advanceTimeBy(MasonTokens.motionMove / 2L)
        val midway = at(3)
        assertNotEquals(from, midway)
        assertNotEquals(to, midway)
        finish()
        assertEquals(to, at(3))
        assertEquals(listOf(1L, 2L, 3L), s.born, "no card was made again")
    }

    @Test fun aNewWidthPlacesAtOnce() = runComposeUiTest {
        val s = Shown(rows(1, 2, 3), 420.dp)
        show(s, model(), on)
        s.width = 200.dp
        settle()
        val now = at(3)
        assertEquals(at(1).x, now.x, "one column")
        finish()
        assertEquals(now, at(3))
        assertEquals(listOf(1L, 2L, 3L), s.born)
    }

    @Test fun motionOffOrReducedPlacesAtOnce() {
        for (motion in listOf(Motion(), Motion(enabled = true, reduced = true))) runComposeUiTest {
            val s = Shown(rows(1, 2, 3), 420.dp)
            show(s, model(), motion)
            val to = at(1).copy(x = at(2).x)
            s.rows = rows(1, 3)
            settle()
            assertEquals(to, at(3), "$motion")
        }
    }

    @Test fun theFirstViewAfterAReconnectPlacesAtOnce() = runComposeUiTest {
        val m = model()
        val s = Shown(rows(1, 2, 3), 420.dp)
        show(s, m, on)
        val to = at(1).copy(x = at(2).x)
        m.apply(ServerMessage(welcome = Welcome()))
        m.apply(View(sidebar = SidebarView()))
        s.rows = rows(1, 3)
        settle()
        assertEquals(to, at(3))
    }

    private fun home() = MonitorModel(MemoryPreferences()).apply {
        connected = true
        home = HomeView(stages = listOf(SidebarSection(state = "developing", title = "Developing", rows = rows(1, 2))))
    }

    /** Folds and unfolds the list through the model: a click would move the hand-driven clock too. */
    private fun ComposeUiTest.fold(motion: Motion, after: ComposeUiTest.() -> Unit) {
        val m = home()
        mainClock.autoAdvance = false
        setContent {
            CompositionLocalProvider(LocalTheme provides theme, LocalMotion provides motion) {
                Box(Modifier.width(700.dp).height(800.dp)) { HomePage(m) }
            }
        }
        settle()
        assertEquals(1, count("home:stage-card:developing:1"))
        runOnUiThread { m.setHomeSectionExpanded("developing", false) }
        settle()
        after()
        assertEquals(0, count("home:stage-card:developing:1"))
        runOnUiThread { m.setHomeSectionExpanded("developing", true) }
        settle()
        assertEquals(1, count("home:stage-card:developing:1"))
    }

    @Test fun aFoldedListIsGoneOnceTheFoldEnds() = runComposeUiTest {
        fold(on) {
            assertEquals(1, count("home:stage-card:developing:1"), "still folding")
            finish()
        }
    }

    @Test fun withMotionOffAListFoldsAtOnce() = runComposeUiTest { fold(Motion()) {} }
}
