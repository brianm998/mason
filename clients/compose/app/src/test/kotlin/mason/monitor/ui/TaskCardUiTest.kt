// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.runComposeUiTest
import androidx.compose.ui.unit.dp
import androidx.compose.ui.platform.testTag
import mason.monitor.*
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

/** Task #2217: the shared task card, rendered offscreen at each size and in a fluid width. */
@OptIn(ExperimentalTestApi::class)
class TaskCardUiTest {
    private val theme = Theme(dark = false, scale = 1.0)

    private fun content() = TaskCardContent(
        id = 7, key = "#7", project = "mason", title = "Fix the thing", state = "proposed", status = "waiting",
        activity = "waiting for you", model = "deep", stateSinceMs = 1, inStateMs = 60_000, typical = "usually 15 min",
        runOn = "runs on marmot", account = "main", blockers = listOf(TaskCardLink(2, "landed")),
        issue = 5, canApprove = true, summary = "what it does", blocks = listOf(TaskCardLink(9)), proposal = "agent",
    )

    /** Task #2835: every line's text style is the theme's body style at the zoom, and the box grows with the zoom. */
    @Test fun textFollowsTheThemeAndTheZoom() = runComposeUiTest {
        for (zoom in listOf(1.0, 1.5, 2.0)) {
            val t = Theme(dark = false, scale = zoom)
            setContent { CompositionLocalProvider(LocalTheme provides t) { TaskCard(content(), TaskCardSize.M) } }
            val card = onNodeWithTag("graph:card:7").fetchSemanticsNode()
            assertEquals(TaskCardSize.M.width(zoom).toInt(), card.size.width, "width at $zoom")
            assertEquals(TaskCardSize.M.height(zoom).toInt(), card.size.height, "height at $zoom")
            for (tag in listOf("card:7:title", "card:7:activity")) {
                val node = onNodeWithTag(tag, useUnmergedTree = true).fetchSemanticsNode()
                val results = mutableListOf<TextLayoutResult>()
                node.config[SemanticsActions.GetTextLayoutResult].action?.invoke(results)
                assertEquals(t.body().fontSize, results.first().layoutInput.style.fontSize, "$tag at $zoom")
                val b = node.boundsInRoot
                val cb = card.boundsInRoot
                assertTrue(b.left >= cb.left && b.right <= cb.right && b.top >= cb.top && b.bottom <= cb.bottom, "$tag inside the card at $zoom")
            }
        }
    }

    @Test fun xsShowsTheKeyLineAndNoTitle() = runComposeUiTest {
        setContent { CompositionLocalProvider(LocalTheme provides theme) { TaskCard(content(), TaskCardSize.XS) } }
        onNodeWithTag("graph:card:7:project", useUnmergedTree = true).assertExists()
        onNodeWithTag("card:7:title", useUnmergedTree = true).assertDoesNotExist()
    }

    @Test fun theBoxIsTheSizesBoxAtEverySize() = runComposeUiTest {
        for (s in TaskCardSize.entries) {
            setContent { CompositionLocalProvider(LocalTheme provides theme) { TaskCard(content(), s) } }
            val b = onNodeWithTag("graph:card:7").fetchSemanticsNode().size
            assertEquals(s.width.toInt(), b.width, s.name)
            assertEquals(s.height.toInt(), b.height, s.name)
        }
    }

    @Test fun sShowsTheTitleAndXLShowsBlockerLinksAndApprove() = runComposeUiTest {
        var opened = 0L
        var approved = 0L
        setContent {
            CompositionLocalProvider(LocalTheme provides theme) {
                TaskCard(content().copy(title = "t", activity = "", model = "", stateSinceMs = 0, inStateMs = 0, typical = "", runOn = "", account = "", issue = 0),
                    TaskCardSize.XL, open = { opened = it }, approve = { approved = it })
            }
        }
        onNodeWithTag("card:7:title", useUnmergedTree = true).assertExists()
        onNodeWithTag("card:link:2", useUnmergedTree = true).performClick()
        assertEquals(2L, opened)
        onNodeWithTag("card:7:approve", useUnmergedTree = true).performClick()
        assertEquals(7L, approved)
    }

    @Test fun aFluidCardTakesItsWidthAndTheHeightOfItsLinesAndHoldsTheAccessory() = runComposeUiTest {
        setContent {
            CompositionLocalProvider(LocalTheme provides theme) {
                Box(Modifier.width(300.dp)) {
                    TaskCard(content(), TaskCardSize.L, width = 300.dp, accessory = { Box(Modifier.testTag("accessory")) })
                }
            }
        }
        val b = onNodeWithTag("graph:card:7").fetchSemanticsNode().size
        assertEquals(300, b.width)
        assertTrue(b.height <= TaskCardSize.L.height.toInt(), "fits the L box: ${b.height}")
        onNodeWithTag("accessory").assertExists()
    }

    @Test fun theSizeControlsStepAndStopAtTheEnds() = runComposeUiTest {
        val model = MonitorModel(MemoryPreferences())
        setContent { CompositionLocalProvider(LocalTheme provides theme) { TaskCardSizeControls(model, "sidebar", idPrefix = "cards") } }
        onNodeWithTag("cards:bigger").performClick()
        assertEquals(TaskCardSize.M, model.taskCardSize("sidebar"))
        repeat(2) { onNodeWithTag("cards:smaller").performClick() }
        assertEquals(TaskCardSize.XS, model.taskCardSize("sidebar"))
        onNodeWithTag("cards:smaller").assertIsNotEnabled()
        assertEquals(TaskCardSize.S, model.taskCardSize("graph"), "a size is kept per view")
    }
}
