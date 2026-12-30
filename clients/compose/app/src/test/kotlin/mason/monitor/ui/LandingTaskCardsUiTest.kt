// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.PixelMap
import androidx.compose.ui.graphics.toPixelMap
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.ComposeUiTest
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertContentDescriptionContains
import androidx.compose.ui.test.assertHasNoClickAction
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.doubleClick
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performMouseInput
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.runComposeUiTest
import androidx.compose.ui.unit.dp
import mason.monitor.*
import mason.v1.BatchLine
import mason.v1.BatchMember
import mason.v1.PlannedGroup
import mason.v1.ProjectLanding
import mason.v1.ConflictInfo
import mason.v1.LandingView
import mason.v1.View
import mason.v1.TaskLanding
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNotNull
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

    private fun labelled(t: Long, difficult: String, file: String) = item(t).copy(
        difficult = difficult, conflicts = listOf(ConflictInfo(with = "#9", kind = "textual", files = listOf(file))))

    private fun close(a: Color, b: Color) =
        listOf(a.red - b.red, a.green - b.green, a.blue - b.blue).all { kotlin.math.abs(it) < 0.02f }

    /** The label's image has a line of [color] at the middle of each side, and none in its rounded corner. */
    private fun assertBordered(img: PixelMap, color: Color, what: String) {
        val w = img.width
        val h = img.height
        for ((x, y) in listOf(w / 2 to 0, w / 2 to h - 1, 0 to h / 2, w - 1 to h / 2)) {
            assertTrue(close(img[x, y], color), "$what: no border at $x,$y of ${w}x$h: ${img[x, y]}")
        }
        assertTrue(!close(img[0, 0], color), "$what: the corner is square")
    }

    private fun ComposeUiTest.pixels(tag: String) = onNodeWithTag(tag).captureToImage().toPixelMap()

    @Test fun conflictLabelsAndChipsHaveABorder() = runComposeUiTest {
        val model = MonitorModel(MemoryPreferences())
        setContent {
            CompositionLocalProvider(LocalTheme provides theme) {
                Column(Modifier.width(460.dp).background(theme.surface)) {
                    LandingTaskCard(model, labelled(1, "many files", "a.rs"))
                    BadgeRows(model, LandingCards.Badges(listOf("client-only"), emptyList()), "badges")
                }
            }
        }
        assertBordered(pixels("landing:difficult:1"), theme.attention, "the difficult label")
        assertBordered(pixels("landing:conflict:1"), theme.muted, "the conflict label")
        assertBordered(pixels("badges:chip"), theme.muted, "a chip")
    }

    @Test fun aWrappedLabelKeepsTheOneLineCornerRadius() = runComposeUiTest {
        val model = MonitorModel(MemoryPreferences())
        val long = "crates/daemon/src/landing/a_rather_long_module_name_that_wraps.rs ".repeat(3).trim()
        setContent {
            CompositionLocalProvider(LocalTheme provides theme, LocalLandingInnerWidth provides 200.0) {
                Column(Modifier.background(theme.surface)) {
                    LandingTaskCard(model, labelled(1, "", "a.rs"))
                    LandingTaskCard(model, labelled(2, "", long))
                }
            }
        }
        // The long label is cut at three lines (#4279); expanding it shows all of its wraps.
        // Through the click action, not a pointer, so no hover or press tint is in the pixels.
        onNodeWithTag("landing:conflict:2").performSemanticsAction(SemanticsActions.OnClick)
        waitForIdle()
        val one = pixels("landing:conflict:1")
        val many = pixels("landing:conflict:2")
        assertTrue(many.height > 3 * one.height, "the long label wraps: ${many.height} against ${one.height}")
        // Where the straight part of the left and top sides begins: the size of the corner.
        fun corner(img: PixelMap): Pair<Int, Int> {
            val x = (0 until img.width).firstOrNull { close(img[it, 0], theme.muted) }
            val y = (0 until img.height).firstOrNull { close(img[0, it], theme.muted) }
            assertNotNull(x, "a top border")
            assertNotNull(y, "a left border")
            return x to y
        }
        val (x, y) = corner(one)
        assertEquals(x to y, corner(many))
        assertTrue(x in 1..9 && y in 1..9, "a small corner: $x, $y")
        // Every pixel of the text is inside the line, the arcs included.
        val r = 8f
        var text = 0
        for (px in 0 until many.width) for (py in 0 until many.height) {
            if (!close(many[px, py], theme.attention)) continue
            text++
            val dx = maxOf(r - (px + 0.5f), (px + 0.5f) - (many.width - r), 0f)
            val dy = maxOf(r - (py + 0.5f), (py + 0.5f) - (many.height - r), 0f)
            val inside = px in 1 until many.width - 1 && py in 1 until many.height - 1 && kotlin.math.hypot(dx, dy) < r - 1
            assertTrue(inside, "text on the border at $px,$py of ${many.width}x${many.height}")
        }
        assertTrue(text > 0, "the text is drawn")
    }

    @Test fun aLongConflictLabelIsCutAndAClickShowsItAll() = runComposeUiTest {
        val model = MonitorModel(MemoryPreferences())
        val long = "crates/daemon/src/landing/a_rather_long_module_name_that_wraps.rs:91 ".repeat(13).trim()
        // A click that the label let through would open the task.
        fun semantic(t: Long, evidence: String) =
            item(t).copy(conflicts = listOf(ConflictInfo(with = "#9", kind = "semantic", evidence = evidence)))
        val shown = card().copy(
            items = listOf(semantic(1, "a\nb\nc"), semantic(2, long)).map { it.copy(status = "queued", batch = 0) },
            batches = emptyList(), planned = emptyList())
        model.apply(View(landing = LandingView(cards = listOf(shown))))
        setContent {
            CompositionLocalProvider(LocalTheme provides theme) { LandingDetailPage(model, LandingRoute.Queue("web")) }
        }
        fun label(t: Long) = onNodeWithTag("landing:conflict:$t", useUnmergedTree = true)
        fun height(t: Long) = label(t).fetchSemanticsNode().size.height
        val before = model.page
        val three = height(1)
        assertEquals(three, height(2), "cut at three lines")
        label(1).assertHasNoClickAction()
        label(2).assertContentDescriptionContains(long, substring = true)
        label(2).performClick()
        waitForIdle()
        assertTrue(height(2) > three, "the click shows it all: ${height(2)} against $three")
        label(2).performClick()
        waitForIdle()
        assertEquals(three, height(2), "a second click cuts it again")
        assertEquals(before, model.page, "the page does not change")
    }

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
            for (tag in listOf("landing:batch-card:web", "landing:planned:web:1")) {
                assertEquals(inner, onNodeWithTag(tag).fetchSemanticsNode().size.width, "$tag at $w")
            }
            onNodeWithTag("landing:more:web").assertExists()
            val grip = onNodeWithTag("landing:grip:web", useUnmergedTree = true).fetchSemanticsNode().size
            assertTrue(grip.height > 0 && grip.width > 0, "the grip line is drawn: $grip")
            assertTrue(onNodeWithTag("landing:edge-left:web").fetchSemanticsNode().size.height > 0, "the left strip can be dragged")
            onNodeWithTag("landing:edge-right:web").assertExists()
            if (w == LandingCards.MIN_WIDTH) {
                onNodeWithTag("landing:more:web").performMouseInput { doubleClick() }
                waitForIdle()
                assertEquals(LandingCards.queueRoute("web"), model.page, "a double-click opens the queue")
            }
        }
    }

    @Test fun theQueuePageShowsEveryWaitingTaskAndTheCardDoesNot() = runComposeUiTest {
        val model = MonitorModel(MemoryPreferences())
        val shown = card().copy(planned = listOf(
            PlannedGroup(ordinal = 1, tasks = listOf(4, 8)), PlannedGroup(ordinal = 2, tasks = listOf(9)),
            PlannedGroup(ordinal = 3, tasks = listOf(10))))
        model.apply(View(landing = LandingView(cards = listOf(shown))))
        var queue by mutableStateOf(false)
        setContent {
            CompositionLocalProvider(LocalTheme provides theme) {
                if (queue) LandingDetailPage(model, LandingRoute.Queue("web")) else LandingCardRow(model, listOf(shown))
            }
        }
        val waiting = listOf(4L, 8L, 9L, 10L, 5L)
        for (t in waiting + 1L) onNodeWithTag("graph:card:$t").assertDoesNotExist()
        onNodeWithTag("landing:planned:web:1").assertExists()
        onNodeWithTag("landing:planned:web:2").assertExists()
        onNodeWithTag("landing:planned:web:3").assertDoesNotExist()
        onNodeWithTag("landing:more:web").assertExists()
        onNodeWithTag("landing:planned:web:1").performMouseInput { doubleClick() }
        waitForIdle()
        assertEquals(LandingCards.queueRoute("web"), model.page)
        queue = true
        waitForIdle()
        for (t in waiting) onNodeWithTag("graph:card:$t").assertExists()
        onNodeWithTag("landing:queued:web").assertExists()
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
