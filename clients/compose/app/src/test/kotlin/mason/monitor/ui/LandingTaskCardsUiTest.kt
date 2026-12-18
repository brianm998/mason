// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.runComposeUiTest
import mason.monitor.*
import mason.v1.BatchLine
import mason.v1.BatchMember
import mason.v1.PlannedGroup
import mason.v1.ProjectLanding
import mason.v1.TaskLanding
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

/** Task #2223: the Landing page's task cards and the project card's grip line, rendered offscreen. */
@OptIn(ExperimentalTestApi::class)
class LandingTaskCardsUiTest {
    private val theme = Theme(dark = false, scale = 1.0)

    private fun item(t: Long, batch: Long = 0) =
        if (batch > 0) TaskLanding(task = t, key = "#$t", title = "Task number $t with a longer title", project = "web",
            status = "in_batch", batch = batch, standing = "verifying")
        else TaskLanding(task = t, key = "#$t", title = "Task number $t with a longer title", project = "web",
            status = "queued", position = t.toInt(), why = "behind 1 batch")

    private fun card() = ProjectLanding(
        project = "web",
        items = listOf(item(1, 3), item(2, 3), item(4), item(5)),
        batches = listOf(BatchLine(id = 3, running = true, phase = "running suites",
            members = listOf(1L, 2L).map { BatchMember(task = it, standing = "verifying") })),
        // Task 8 is planned but the items lack it: it still gets a card.
        planned = listOf(PlannedGroup(ordinal = 1, tasks = listOf(4, 8))),
    )

    @Test fun aTaskCardTakesTheInnerWidth() = runComposeUiTest {
        var inner by mutableStateOf(200.0)
        val model = MonitorModel(MemoryPreferences())
        setContent {
            CompositionLocalProvider(LocalTheme provides theme, LocalLandingInnerWidth provides inner) {
                LandingTaskCard(model, item(1, 3))
            }
        }
        val narrow = onNodeWithTag("graph:card:1").fetchSemanticsNode().size
        assertEquals(200, narrow.width)
        onNodeWithTag("landing:extras:1").assertExists()
        inner = 460.0
        waitForIdle()
        val wide = onNodeWithTag("graph:card:1").fetchSemanticsNode().size
        assertEquals(460, wide.width)
        // The wider card wraps its title less, so compare what shows, not the heights.
        val c = LandingCards.taskContent(item(1, 3))
        assertTrue(TaskCardLayout.fit(c, TaskCardSize.XXL, 460.0).lines.containsAll(TaskCardLayout.fit(c, TaskCardSize.M, 200.0).lines),
            "XXL shows at least what M does")
    }

    @Test fun aProjectCardsTaskCardsFillItsInnerWidthAtItsNarrowestAndWidest() = runComposeUiTest {
        val model = MonitorModel(MemoryPreferences())
        for (w in listOf(LandingCards.MIN_WIDTH, LandingCards.MAX_WIDTH)) {
            model.setCardWidth("web", w)
            setContent { CompositionLocalProvider(LocalTheme provides theme) { LandingCardRow(model, listOf(card())) } }
            val inner = LandingCards.innerWidth(w - 2 * LandingCards.EDGE_WIDTH, theme.spacingLarge.value.toDouble()).toInt()
            assertEquals(w.toInt(), onNodeWithTag("landing:card:web").fetchSemanticsNode().size.width)
            for (t in listOf(1L, 2L, 4L, 5L, 8L)) {
                assertEquals(inner, onNodeWithTag("graph:card:$t").fetchSemanticsNode().size.width, "task $t at $w")
            }
            onNodeWithTag("landing:queued:web").assertExists()
            val grip = onNodeWithTag("landing:grip:web", useUnmergedTree = true).fetchSemanticsNode().size
            assertTrue(grip.height > 0 && grip.width > 0, "the grip line is drawn: $grip")
            assertTrue(onNodeWithTag("landing:edge-left:web").fetchSemanticsNode().size.height > 0, "the left strip can be dragged")
            onNodeWithTag("landing:edge-right:web").assertExists()
            if (w == LandingCards.MIN_WIDTH) {
                onNodeWithTag("graph:card:1").performClick()
                assertEquals(Page.Task(1), model.page, "a click opens the task")
            }
        }
    }

    @Test fun homesLandingListUsesSmallCardsAndHasNoPerItemLandNow() = runComposeUiTest {
        val model = MonitorModel(MemoryPreferences())
        model.connected = true
        model.isOwner = true
        val items = listOf(item(1, 3).copy(allowed_actions = listOf("land_now")), item(4))
        setContent {
            CompositionLocalProvider(LocalTheme provides theme) {
                LandingItems(model, items, listOf(BatchLine(id = 3, running = true, members = listOf(BatchMember(task = 1)))))
            }
        }
        onNodeWithTag("batchheader:3").assertExists()
        val s = onNodeWithTag("graph:card:1").fetchSemanticsNode().size
        assertTrue(s.height <= TaskCardSize.S.height.toInt() + 1, "an S card: ${s.height}")
        onNodeWithTag("landnow:1").assertDoesNotExist()
        onNodeWithTag("graph:card:4").assertExists()
    }
}
