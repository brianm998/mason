// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.runComposeUiTest
import androidx.compose.ui.unit.dp
import mason.monitor.*
import mason.v1.*
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

/** Task #2222: the stage pages and the Landed page drawn as shared task cards in a grid, offscreen. */
@OptIn(ExperimentalTestApi::class)
class SectionCardPagesTest {
    private val theme = Theme(dark = false, scale = 1.0)

    private fun row(id: Long, state: String, actions: List<String>) =
        TaskRow(id = id, key = "#$id", project = "mason", title = "Task number $id with a title", state = state, allowed_actions = actions)

    private fun model(state: String, actions: List<String> = emptyList(), n: Int = 6): MonitorModel {
        // Auto is the default (task #2990); these cases are about fixed sizes, so the page starts at M.
        val m = MonitorModel(MemoryPreferences().also { it.setString("taskCard.size.${TaskCardGrid.sectionView(state)}", "M") })
        m.connected = true
        m.isOwner = true
        m.sidebar = SidebarView(sections = listOf(SidebarSection(state = state, rows = (1..n).map { row(it.toLong(), state, actions) })))
        return m
    }

    private fun androidx.compose.ui.test.ComposeUiTest.page(m: MonitorModel, name: String, width: Int = 700) = setContent {
        CompositionLocalProvider(LocalTheme provides theme) { Box(Modifier.width(width.dp)) { SectionPage(m, name) } }
    }

    @Test fun queuedCardsAreAGridAtTheDefaultM() = runComposeUiTest {
        val m = model("queued")
        page(m, "queued")
        val one = onNodeWithTag("stage-row:queued:1").getBoundsInRoot()
        val two = onNodeWithTag("stage-row:queued:2").getBoundsInRoot()
        assertEquals(one.top, two.top, "the first two cards share a row")
        assertEquals(TaskCardSize.M.width + TaskCardGrid.GAP, (two.left - one.left).value.toDouble(), 0.5, "an M card and a 12 dp gap")
        assertEquals(TaskCardSize.M.width.toInt(), onNodeWithTag("graph:card:1").fetchSemanticsNode().size.width)
        onNodeWithTag("cards:queued:bigger").assertExists()
        onNodeWithTag("graph:card:3").performClick()
        assertEquals(Page.Task(3), m.page)
    }

    @Test fun plusAndMinusChangeThisPageOnly() = runComposeUiTest {
        val m = model("queued")
        page(m, "queued")
        onNodeWithTag("cards:queued:bigger").performClick()
        assertEquals(TaskCardSize.L, m.taskCardSize(TaskCardGrid.sectionView("queued"), fallback = TaskCardGrid.SECTION_DEFAULT))
        assertEquals(TaskCardSize.L.width.toInt(), onNodeWithTag("graph:card:1").fetchSemanticsNode().size.width)
        assertEquals(TaskCardSize.M, m.taskCardSize(TaskCardGrid.sectionView("testing"), fallback = TaskCardGrid.SECTION_DEFAULT))
        repeat(5) { onNodeWithTag("cards:queued:smaller").performClick() }
        onNodeWithTag("cards:queued:smaller").assertIsNotEnabled()
        assertEquals(TaskCardSize.XS.width.toInt(), onNodeWithTag("graph:card:1").fetchSemanticsNode().size.width)
    }

    @Test fun aNarrowPageWrapsToOneColumn() = runComposeUiTest {
        page(model("queued", n = 2), "queued", width = 200)
        val one = onNodeWithTag("stage-row:queued:1").getBoundsInRoot()
        val two = onNodeWithTag("stage-row:queued:2").getBoundsInRoot()
        assertTrue(two.top > one.top, "one card a row")
    }

    @Test fun testingKeepsSkipOnEachCardAndTheButtonForAllAbove() = runComposeUiTest {
        val m = model("testing", listOf("skip_test"))
        page(m, "testing")
        onNodeWithTag("testing:skip-all").assertExists()
        onNodeWithTag("testing:skip:1").assertExists()
        assertTrue(onNodeWithTag("testing:skip-all").getBoundsInRoot().bottom <= onNodeWithTag("stage-row:testing:1").getBoundsInRoot().top)
    }

    @Test fun proposedCardsCarryApprove() = runComposeUiTest {
        page(model("proposed", listOf("approve")), "proposed")
        onNodeWithTag("row:1:approve").assertExists()
        // The card's own Approve line is not drawn as well.
        onNodeWithTag("card:1:approve", useUnmergedTree = true).assertDoesNotExist()
    }

    @Test fun accessoryOnlyWhereThePageHasPerCardControls() {
        val m = model("testing", listOf("skip_test"))
        val r = m.sectionRows("testing").first()
        assertTrue(stageCardAccessory(m, "testing", r) != null)
        assertTrue(stageCardAccessory(m, "queued", r) == null)
        m.isOwner = false
        assertTrue(stageCardAccessory(m, "testing", r) == null, "a viewer gets no Skip testing")
    }

    @Test fun landedCardsAreSharedCardsSizedForThePage() = runComposeUiTest {
        val m = MonitorModel(MemoryPreferences())
        m.landed = LandedView(columns = listOf(LandedColumn(project = "alpha", groups = listOf(
            LandedGroup(cards = listOf(LandedCard(id = 1, key = "#1", title = "One", landed_ms = 10))),
        ))))
        setContent { CompositionLocalProvider(LocalTheme provides theme) { LandedPage(m) } }
        assertEquals(160, onNodeWithTag("graph:card:1").fetchSemanticsNode().size.width, "S is drawn at the column's 160 dp")
        repeat(4) { onNodeWithTag("cards:landed:bigger").performClick() }
        assertEquals(TaskCardSize.XXL, m.taskCardSize(TaskCardGrid.LANDED_VIEW, fallback = TaskCardGrid.LANDED_DEFAULT))
        assertEquals(TaskCardSize.XXL.width.toInt(), onNodeWithTag("graph:card:1").fetchSemanticsNode().size.width)
        onNodeWithTag("landed:card:1").performClick()
        assertEquals(Page.Task(1), m.page)
    }
}
