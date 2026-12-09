// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.runComposeUiTest
import androidx.compose.foundation.layout.width
import androidx.compose.ui.unit.dp
import mason.monitor.*
import mason.v1.*
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

/** The Landed page and the ways to it, rendered offscreen from fixed views. */
@OptIn(ExperimentalTestApi::class)
class LandedPageTest {
    private val theme = Theme(dark = false, scale = 1.0)

    private fun card(id: Long, ms: Long) = LandedCard(id = id, key = "#$id", title = "Task $id", landed_ms = ms)

    private fun landedView() = LandedView(columns = listOf(
        LandedColumn(project = "alpha", hidden = 3, groups = listOf(
            LandedGroup(release = "Not released yet", cards = listOf(card(1, 100), card(2, 200))),
            LandedGroup(release = "1.2", tag = "v1.2", released_ms = 50, cards = listOf(card(3, 10))),
        )),
        LandedColumn(project = "beta", groups = listOf(LandedGroup(cards = listOf(card(4, 5))))),
    ))

    @Test fun graphLandedCellOpensTheLandedPage() = runComposeUiTest {
        val model = MonitorModel()
        model.taskGraph = TaskGraphView(
            nodes = listOf(GraphNode(id = 1, key = "#1", slot = 0, lane = 0, status = "running")),
            landed_count = 2,
            bands = listOf(GraphBand("normal", 0, 0, 1)),
        )
        setContent { CompositionLocalProvider(LocalTheme provides theme) { TaskGraphPage(model) } }
        onNodeWithTag("graph:band:normal").assertExists()
        onNodeWithTag("graph:landed").assertExists().performClick()
        assertEquals(Page.Landed, model.page)
    }

    @Test fun columnsShowReleaseHeadingsAndNewestFirst() = runComposeUiTest {
        val model = MonitorModel()
        model.landed = landedView()
        setContent { CompositionLocalProvider(LocalTheme provides theme) { LandedPage(model) } }
        onNodeWithTag("landed:column:alpha").assertExists()
        onNodeWithTag("landed:column:beta").assertExists()
        onNodeWithTag("landed:heading:alpha:0").assertExists()
        onNodeWithTag("landed:heading:alpha:1").assertExists()
        // The project without release trains draws no heading.
        onNodeWithTag("landed:heading:beta:0").assertDoesNotExist()
        val newer = onNodeWithTag("landed:card:2").getBoundsInRoot()
        val older = onNodeWithTag("landed:card:1").getBoundsInRoot()
        assertTrue(newer.top < older.top, "the newest card is first")
        onNodeWithTag("landed:older:alpha").assertExists()
        onNodeWithTag("landed:older:beta").assertDoesNotExist()
        onNodeWithTag("landed:card:3").performClick()
        assertEquals(Page.Task(3), model.page)
    }

    @Test fun emptyViewSaysSo() = runComposeUiTest {
        val model = MonitorModel()
        model.landed = LandedView()
        setContent { CompositionLocalProvider(LocalTheme provides theme) { LandedPage(model) } }
        onNodeWithTag("landed:empty").assertExists()
    }

    @Test fun sidebarLandedHeaderOpensThePage() = runComposeUiTest {
        val model = MonitorModel()
        model.sidebar = SidebarView(sections = listOf(SidebarSection(state = "landed", title = "Landed", count = 4)))
        setContent { CompositionLocalProvider(LocalTheme provides theme) { SidebarPane(model, 300.dp) } }
        onNodeWithTag("section-open:landed").performClick()
        assertEquals(Page.Landed, model.page)
    }

    @Test fun doubleClickOnTheLandedTileAlwaysOpensThePage() {
        val m = MonitorModel()
        m.connected = true
        m.sidebar = SidebarView(sections = listOf(SidebarSection(state = "landed", rows = listOf(TaskRow(id = 7)))))
        m.tileDoubleClicked("landed")
        assertEquals(Page.Landed, m.page)
    }

    @Test fun subscriptionAndAddress() {
        val m = MonitorModel()
        m.go(Page.Landed)
        assertTrue(MonitorConnection.subscribeMessage(m).subscribe!!.views.contains(ViewKind.LANDED))
        assertEquals(Page.Landed, Page.from(Page.Landed.url))
        assertEquals(Page.Landed, Page.sectionPage("landed"))
    }
}
