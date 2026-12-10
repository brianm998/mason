// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.toPixelMap
import androidx.compose.ui.test.ComposeUiTest
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.runComposeUiTest
import androidx.compose.ui.unit.dp
import mason.monitor.*
import mason.v1.*
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotEquals
import kotlin.test.assertTrue

/**
 * Task #2221: the Compose sidebar's rows are task cards at the panel's width, rendered offscreen. The clock is
 * advanced by hand, one frame per change, so the row's ticking time cannot keep the test from idling.
 */
@OptIn(ExperimentalTestApi::class)
class SidebarCardUiTest {
    private val theme = Theme(dark = false, scale = 1.0)

    private fun row() = TaskRow(
        id = 4321, key = "#4321", title = "Cards", project = "mason", state = "proposed",
        in_state_ms = 61_000, typical = "usually 5 to 8 min", display = "a rather long model display name",
        run_on_override = "marmot", proposal = "agent · pipeline", issue = 12, issue_url = "https://example.com/12",
        blockers = listOf(3, 4),
    )

    private fun model(): MonitorModel {
        val m = MonitorModel()
        m.sidebar = SidebarView(sections = listOf(SidebarSection(state = "proposed", title = "Proposed", count = 1, rows = listOf(row()))))
        return m
    }

    private fun ComposeUiTest.placed(tag: String): Boolean =
        onAllNodesWithTag(tag, useUnmergedTree = true).fetchSemanticsNodes(atLeastOneRootRequired = false).any { it.layoutInfo.isPlaced }

    @Test fun aFullRowKeepsItsContentOnTheCardAndUnderIt() = runComposeUiTest {
        val m = model()
        // The row's time ticks every second for ever: with the clock advancing on its own the test never idles.
        mainClock.autoAdvance = false
        setContent { CompositionLocalProvider(LocalTheme provides theme) { SidebarPane(m, 400.dp) } }
        mainClock.advanceTimeByFrame()
        onNodeWithTag("row:proposed:4321").assertExists()
        for (t in listOf("row:4321", "row:4321:wait", "row:4321:run-on", "row:4321:proposal", "row:4321:meta",
            "row:4321:typical", "row:4321:model", "issue:4321", "row:4321:blocked-by")) {
            assertTrue(placed(t), "$t is shown")
        }
        onNodeWithTag("row:4321").performClick()
        assertEquals(Page.Task(4321), m.page)
    }

    @Test fun theCardFollowsThePanelWidth() = runComposeUiTest {
        val m = model()
        var width by mutableStateOf(220)
        // The row's time ticks every second for ever: with the clock advancing on its own the test never idles.
        mainClock.autoAdvance = false
        setContent { CompositionLocalProvider(LocalTheme provides theme) { SidebarPane(m, width.dp) } }
        mainClock.advanceTimeByFrame()
        val side = (theme.spacing.value * 2).toInt()
        for (w in listOf(220, 360)) {
            width = w
            mainClock.advanceTimeByFrame()
            assertEquals(w - side, onNodeWithTag("row:4321").fetchSemanticsNode().size.width, "card at panel $w")
        }
    }

    @Test fun theModelGivesWayFirstThenTheUsualTime() = runComposeUiTest {
        val m = model()
        var width by mutableStateOf(600)
        // The row's time ticks every second for ever: with the clock advancing on its own the test never idles.
        mainClock.autoAdvance = false
        setContent { CompositionLocalProvider(LocalTheme provides theme) { SidebarPane(m, width.dp) } }
        mainClock.advanceTimeByFrame()
        assertTrue(placed("row:4321:model") && placed("row:4321:typical"), "all fit at 600")
        var sawTypicalWithoutModel = false
        for (w in 600 downTo 100 step 10) {
            width = w
            mainClock.advanceTimeByFrame()
            val model = placed("row:4321:model")
            val typical = placed("row:4321:typical")
            assertFalse(model && !typical, "the usual time never goes before the model (at $w)")
            if (typical && !model) sawTypicalWithoutModel = true
        }
        assertTrue(sawTypicalWithoutModel, "some width shows the usual time without the model")
        assertFalse(placed("row:4321:model") || placed("row:4321:typical"), "both gone at the narrowest")
    }

    @Test fun theSelectedCardHasAnAccentRing() = runComposeUiTest {
        val m = model()
        // The row's time ticks every second for ever: with the clock advancing on its own the test never idles.
        mainClock.autoAdvance = false
        setContent { CompositionLocalProvider(LocalTheme provides theme) { SidebarPane(m, 300.dp) } }
        mainClock.advanceTimeByFrame()
        val plain = onNodeWithTag("row:4321").captureToImage().toPixelMap()
        m.go(Page.Task(4321))
        mainClock.advanceTimeByFrame()
        val ringed = onNodeWithTag("row:4321").captureToImage().toPixelMap()
        assertEquals(plain.height, ringed.height, "the ring takes no room")
        val y = plain.height / 2
        assertNotEquals(plain[0, y], ringed[0, y], "the edge is the accent when selected")
    }

    @Test fun cardsSitAFixedGapApart() = runComposeUiTest {
        val m = MonitorModel()
        val second = row().copy(id = 4322, key = "#4322")
        m.sidebar = SidebarView(sections = listOf(SidebarSection(state = "proposed", title = "Proposed", count = 2, rows = listOf(row(), second))))
        // The row's time ticks every second for ever: with the clock advancing on its own the test never idles.
        mainClock.autoAdvance = false
        setContent { CompositionLocalProvider(LocalTheme provides theme) { SidebarPane(m, 300.dp) } }
        mainClock.advanceTimeByFrame()
        val a = onNodeWithTag("row:proposed:4321").fetchSemanticsNode().boundsInRoot
        val b = onNodeWithTag("row:proposed:4322").fetchSemanticsNode().boundsInRoot
        assertEquals(a.bottom, b.top, "the rows touch; each holds half the gap")
        val cardA = onNodeWithTag("row:4321").fetchSemanticsNode().boundsInRoot
        val cardB = onNodeWithTag("row:4322").fetchSemanticsNode().boundsInRoot
        val half = (SidebarCard.GAP / 2).toFloat()
        assertEquals(half, cardA.top - a.top, 0.5f)
        // Under card A sit its issue link and blockers; from there to card B is the fixed gap's other half and this one.
        assertEquals(half, cardB.top - b.top, 0.5f)
    }
}
