// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.test.ComposeUiTest
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.runComposeUiTest
import mason.MasonTokens
import mason.monitor.*
import mason.v1.*
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotEquals
import kotlin.test.assertTrue

/** Task #3772: the Landing page's step highlight, tasks and batches move and fade. Offscreen, on a hand-driven clock. */
@OptIn(ExperimentalTestApi::class)
class LandingMotionTest {
    private val theme = Theme(dark = false, scale = 1.0)
    private val on = Motion(enabled = true)
    private val still = listOf(Motion(), Motion(enabled = true, reduced = true))

    private val steps = listOf("forming", "merging", "lint", "suites", "promoting")

    private fun batch(id: Long, current: Int, members: List<Long> = emptyList()) = BatchLine(
        id = id, project = "web", running = true, phase = "running suites",
        members = members.map { BatchMember(task = it, standing = "verifying") },
        current_step = BatchCurrentStep(id = steps[current], name = steps[current], index = current + 1, total = steps.size),
        steps = steps.mapIndexed { i, s ->
            BatchStep(id = s, name = s, state = if (i < current) "done" else if (i == current) "current" else "pending", round = 1)
        },
    )

    private fun card(planned: List<Long> = listOf(4, 5), batches: List<BatchLine> = emptyList(), ends: String = "") = ProjectLanding(
        project = "web",
        items = planned.map { TaskLanding(task = it, key = "#$it", title = "Task $it", project = "web", status = "queued") },
        batches = batches,
        planned = listOf(PlannedGroup(ordinal = 1, tasks = planned, ends_text = ends)),
        // A debt keeps the card when nothing else is going on.
        debts = listOf(DebtLine()),
    )

    private fun view(card: ProjectLanding) = View(landing = LandingView(cards = listOf(card)))

    private fun model(card: ProjectLanding) = MonitorModel(MemoryPreferences()).also {
        it.setCardWidth("web", 900.0)
        it.apply(view(card))
    }

    private fun ComposeUiTest.show(m: MonitorModel, motion: Motion) {
        mainClock.autoAdvance = false
        setContent {
            CompositionLocalProvider(LocalTheme provides theme, LocalMotion provides motion) { LandingCardRow(m, m.landing!!.cards) }
        }
        settle()
    }

    private fun ComposeUiTest.settle() = repeat(3) { mainClock.advanceTimeByFrame() }
    private fun ComposeUiTest.finish() { mainClock.advanceTimeBy(MasonTokens.motionMove + MasonTokens.motionNormal + 100L); settle() }
    private fun ComposeUiTest.node(tag: String) = onNodeWithTag(tag, useUnmergedTree = true).fetchSemanticsNode()
    private fun ComposeUiTest.shown(tag: String) = onAllNodesWithTag(tag, useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty()
    private fun ComposeUiTest.top(task: Long) = node("graph:card:$task").positionInRoot.y
    private fun ComposeUiTest.highlight(): Rect = node("landing-step-chips:3").config[StepHighlightBounds]()!!

    private fun ComposeUiTest.chip(step: String): Rect {
        val c = node("landing-step:3:$step")
        val at = c.positionInRoot - node("landing-step-chips:3").positionInRoot
        return Rect(at.x, at.y, at.x + c.size.width, at.y + c.size.height)
    }

    private fun assertSame(want: Rect, got: Rect) {
        assertEquals(want.left, got.left, 1f, "$want, $got")
        assertEquals(want.top, got.top, 1f, "$want, $got")
        assertEquals(want.right, got.right, 1f, "$want, $got")
        assertEquals(want.bottom, got.bottom, 1f, "$want, $got")
    }

    @Test fun theHighlightMovesFromTheOldStepToTheNewOne() = runComposeUiTest {
        val m = model(card(batches = listOf(batch(3, 1))))
        show(m, on)
        val start = highlight()
        assertSame(chip("merging"), start)
        m.apply(view(card(batches = listOf(batch(3, 3)))))
        settle()
        assertTrue(highlight().left < chip("suites").left - 1, "on its way, not there yet: ${highlight()}")
        finish()
        assertSame(chip("suites"), highlight())
    }

    @Test fun withMotionOffOrReducedTheHighlightIsThereAtOnce() {
        for (motion in still) runComposeUiTest {
            val m = model(card(batches = listOf(batch(3, 1))))
            show(m, motion)
            m.apply(view(card(batches = listOf(batch(3, 3)))))
            settle()
            assertSame(chip("suites"), highlight())
        }
    }

    @Test fun aReorderedTaskKeepsItsNodeAndSlides() = runComposeUiTest {
        val m = model(card(listOf(4, 5)))
        show(m, on)
        val first = top(4)
        val second = top(5)
        val ids = listOf(4L, 5L).map { node("graph:card:$it").id }
        m.apply(view(card(listOf(5, 4))))
        settle()
        assertEquals(ids, listOf(4L, 5L).map { node("graph:card:$it").id }, "keyed by task id")
        assertTrue(top(4) < second - 1, "on its way, not there yet")
        finish()
        assertEquals(second, top(4), 1f)
        assertEquals(first, top(5), 1f)
    }

    @Test fun aReorderedMemberKeepsItsNode() = runComposeUiTest {
        val m = model(card(emptyList(), listOf(batch(3, 1, listOf(1, 2)))))
        show(m, on)
        val second = top(2)
        val id = node("graph:card:1").id
        m.apply(view(card(emptyList(), listOf(batch(3, 1, listOf(2, 1))))))
        settle()
        assertEquals(id, node("graph:card:1").id)
        finish()
        assertEquals(second, top(1), 1f)
    }

    @Test fun withMotionOffOrReducedAReorderIsImmediate() {
        for (motion in still) runComposeUiTest {
            val m = model(card(listOf(4, 5)))
            show(m, motion)
            val second = top(5)
            m.apply(view(card(listOf(5, 4))))
            settle()
            assertEquals(second, top(4), 1f)
        }
    }

    @Test fun aChangedTextMovesNothing() = runComposeUiTest {
        val m = model(card())
        show(m, on)
        val before = top(4)
        m.apply(view(card(ends = "ends when the window closes, ".repeat(8))))
        settle()
        val after = top(4)
        assertNotEquals(before, after, "the longer line pushed the task down")
        finish()
        assertEquals(after, top(4), 1f, "at once, not sliding")
    }

    @Test fun theFirstViewAfterAReconnectDoesNotAnimate() = runComposeUiTest {
        val m = model(card(listOf(4, 5), listOf(batch(3, 1))))
        show(m, on)
        val second = top(5)
        m.apply(ServerMessage(welcome = Welcome()))
        m.apply(view(card(listOf(5, 4), listOf(batch(3, 3)))))
        settle()
        assertEquals(second, top(4), 1f)
        assertSame(chip("suites"), highlight())
    }

    @Test fun aBatchThatEndsCollapses() = runComposeUiTest {
        val m = model(card(batches = listOf(batch(3, 1))))
        show(m, on)
        val before = top(4)
        m.apply(view(card()))
        settle()
        assertTrue(shown("landing-step-strip:3"), "still collapsing")
        finish()
        assertFalse(shown("landing-step-strip:3"))
        assertTrue(top(4) < before)
    }

    @Test fun withMotionOffABatchThatEndsIsGoneAtOnce() = runComposeUiTest {
        val m = model(card(batches = listOf(batch(3, 1))))
        show(m, Motion())
        m.apply(view(card()))
        settle()
        assertFalse(shown("landing-step-strip:3"))
    }
}
