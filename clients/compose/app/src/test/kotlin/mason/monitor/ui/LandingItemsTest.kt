// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.runComposeUiTest
import mason.monitor.LandNowTarget
import mason.monitor.MemoryPreferences
import mason.monitor.Page
import mason.monitor.askExpress
import mason.monitor.askLandNowFromTask
import mason.v1.HeaderView
import mason.v1.LandingView
import mason.v1.ProjectLanding
import mason.v1.View
import mason.monitor.MonitorModel
import mason.monitor.askCloseWindow
import mason.monitor.askLandNow
import mason.monitor.canCloseWindow
import mason.monitor.confirmCloseWindow
import mason.monitor.canLandNow
import mason.monitor.cancelLandNow
import mason.monitor.confirmLandNow
import mason.monitor.landNowBatches
import mason.monitor.landNowLabel
import mason.v1.BatchLine
import mason.v1.Command
import mason.v1.TaskLanding
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

@OptIn(ExperimentalTestApi::class)
class LandingItemsTest {
    private fun item(task: Long, batch: Long = 0, position: Int = 0, why: String = "") =
        if (batch > 0) {
            TaskLanding(task = task, key = "#$task", title = "t$task", status = "in_batch", batch = batch,
                phase = "running suites", phase_index = 2, phase_total = 4, phase_ms = 120_000)
        } else {
            TaskLanding(task = task, key = "#$task", title = "t$task", status = "queued", position = position, why = why)
        }

    @Test
    fun groupsLandingAboveQueuedInQueueOrder() {
        val g = landingGroups(listOf(item(3, position = 2, why = "x"), item(1, batch = 7), item(4, position = 1, why = "x")))
        assertEquals(listOf(1L), g.first.map { it.task })
        assertEquals(listOf(4L, 3L), g.second.map { it.task })
    }

    @Test
    fun text() {
        assertEquals("#1 t1: batch #7, running suites, phase 2 of 4 ▰▰▱▱, 2 min", landingItemText(item(1, batch = 7)))
        assertEquals("#3 t3: queued #1, behind 1 batch", landingItemText(item(3, position = 1, why = "behind 1 batch")))
    }

    @Test
    fun batchGroupsUnderOneHeaderAndMembersCarryNoBatchText() {
        fun member(t: Long, b: Long) = item(t, batch = b).copy(standing = "verifying")
        val h = BatchLine(
            id = 7, running = true, phase = "red", state_text = "red in lint, splitting (round 1, 2 tasks left)",
            severity = "warn", phase_ms = 17 * 60_000, typical_ms = 6 * 60_000,
            members = listOf(1L, 2L).map { mason.v1.BatchMember(task = it, standing = "verifying") },
            allowed_actions = listOf("land_now"),
        )
        val loose = item(9, batch = 0).copy(status = "in_batch")
        val l = landingLayout(listOf(loose, member(1, 7), member(2, 7)), listOf(h))
        assertEquals(listOf(7L), l.groups.map { it.batch })
        assertEquals(listOf(1L, 2L), l.groups[0].members.map { it.task })
        assertEquals(listOf(9L), l.loose.map { it.task })
        assertEquals(
            "Batch #7 · 2 tasks · red in lint, splitting (round 1, 2 tasks left) · 17 min (usually ~6 min)",
            batchHeaderText(l.groups[0]),
        )
        l.groups[0].members.forEach { assertFalse(landingItemText(it).contains("batch #"), landingItemText(it)) }
        assertEquals("#1 t1: verifying", landingItemText(member(1, 7)))
        assertFalse(batchHeaderText(LandingBatchGroup(7, h.copy(typical_ms = 0), emptyList())).contains("usually"))
        assertEquals(listOf(7L), landNowBatches(listOf(h)).map { it.id })
    }

    @Test
    fun batchHeaderCountsTasksNotMembers() {
        val h = BatchLine(
            id = 8, running = true, phase = "verifying", tasks = (1L..12L).toList(),
            landed = (1L..4L).toList(), parked = listOf(5L, 6L),
            members = (7L..12L).map { mason.v1.BatchMember(task = it) },
        )
        assertTrue(batchHeaderText(LandingBatchGroup(8, h, emptyList())).startsWith("Batch #8 · 12 tasks"))
    }

    @Test
    fun batchHeaderNamesTheSuitesInFlight() {
        val gh = mason.v1.BatchSuiteProgress(name = "cargo-workspace", place = "GitHub", activity = "step 4 of 7 (cargo test)")
        val h = BatchLine(
            id = 1010, running = true, phase = "verifying", phase_ms = 19 * 60_000,
            state_text = "running suites: cargo-workspace on GitHub, step 4 of 7 (cargo test)",
            phase_words = "running suites", suites = listOf(gh),
            members = (1L..6L).map { mason.v1.BatchMember(task = it) },
        )
        assertEquals(
            "Batch #1010 · 6 tasks · running suites · cargo-workspace on GitHub · step 4 of 7 (cargo test) · 19 min",
            batchHeaderText(LandingBatchGroup(1010, h, emptyList())),
        )
        val node = mason.v1.BatchSuiteProgress(
            name = "cargo-workspace", place = "marmot", done = 1212, total = 3635, total_expected = true,
        )
        assertEquals(
            "Batch #1010 · 6 tasks · running suites · cargo-workspace on marmot · 1,212 of ~3,635 tests · 19 min",
            batchHeaderText(LandingBatchGroup(1010, h.copy(suites = listOf(node)), emptyList())),
        )
        assertEquals("1,212 tests", batchSuiteCount(node.copy(total = 0)))
        assertEquals("", batchSuiteCount(gh))
    }

    @Test
    fun lintStepActivityDrawsAStepBar() {
        val a = "step 6 of 7 (clippy), 120 of 253 crates"
        assertEquals((5.0 + 120.0 / 253.0) / 7.0, batchStepFraction(a)!!, 1e-9)
        assertEquals(6.0 / 7.0, batchStepFraction("step 7 of 7 (conformance)")!!, 1e-9)
        assertNull(batchStepFraction("running"))
        assertNull(batchStepFraction("group 2 of 2"))
        val lint = mason.v1.BatchSuiteProgress(name = "lint", place = "marmot", activity = a)
        val h = BatchLine(id = 5, running = true, phase_words = "running suites", suites = listOf(lint))
        assertNotNull(batchStepBar(LandingBatchGroup(5, h, emptyList())))
        assertNull(batchStepBar(LandingBatchGroup(5, h.copy(suites = listOf(lint.copy(activity = "running"))), emptyList())))
    }

    private fun owner(): MonitorModel {
        val m = MonitorModel()
        m.connected = true
        m.isOwner = true
        return m
    }

    private fun offered(i: TaskLanding) = i.copy(allowed_actions = listOf("land_now"))

    private fun batch(id: Long, running: Boolean, vararg actions: String) =
        BatchLine(id = id, running = running, phase = "verifying", tasks = listOf(1, 2), allowed_actions = actions.toList())

    @Test
    fun landNowIsOfferedOnlyWhereAllowedAndTheDeviceCanAct() {
        val m = owner()
        assertTrue(m.canLandNow(offered(item(1, batch = 7))))
        assertTrue(m.canLandNow(offered(item(3, position = 1))))
        assertFalse(m.canLandNow(item(1, batch = 7)), "the daemon did not offer it (promoting or landed)")
        assertTrue(m.canLandNow(batch(7, true, "land_now")))
        assertFalse(m.canLandNow(batch(7, true)))
        assertFalse(m.canLandNow(batch(7, false, "land_now")))
        assertEquals(listOf(7L), landNowBatches(listOf(batch(7, true, "land_now"), batch(8, true))).map { it.id })
        m.isOwner = false
        assertFalse(m.canLandNow(offered(item(1, batch = 7))), "not the owner's device")
        assertFalse(m.canLandNow(batch(7, true, "land_now")))
    }

    @Test
    fun closeWindowIsOfferedOnlyOnTheFirstWindowGroupWhereTheDeviceCanAct() {
        val m = owner()
        val first = mason.v1.PlannedGroup(ordinal = 1, tasks = listOf(1L, 2L, 3L), ends = "window", can_close_window = true)
        val second = mason.v1.PlannedGroup(ordinal = 2, tasks = listOf(4L), ends = "end_of_queue")
        assertTrue(m.canCloseWindow(first))
        assertFalse(m.canCloseWindow(second))
        val sent = mutableListOf<Command>()
        m.sender = { c -> sent += c }
        m.askCloseWindow("mason", 3)
        assertTrue(sent.isEmpty(), "nothing is sent before the confirm")
        assertTrue(m.closeWindowAsk!!.confirmText.contains("with their tests"))
        m.confirmCloseWindow()
        assertEquals(listOf("mason"), sent.map { it.close_window?.project })
        m.isOwner = false
        assertFalse(m.canCloseWindow(first), "not the owner's device")
    }

    @Test
    fun theRootDrawsTheLandNowQuestionForATestingTask() = runComposeUiTest {
        val m = MonitorModel(MemoryPreferences()).also { it.connected = true; it.isOwner = true; it.header = HeaderView() }
        val sent = mutableListOf<Command>()
        m.sender = { c -> sent += c }
        setContent { RootView(m, dark = false) }
        m.askLandNowFromTask(5)
        waitForIdle()
        onNodeWithTag("landnow-confirm").performClick()
        assertEquals(listOf(5L), sent.mapNotNull { it.land_now?.task })
        // The Landing page has its own testing pause host: the express list is still drawn once.
        m.go(Page.Landing)
        m.apply(View(landing = LandingView(cards = listOf(ProjectLanding(project = "mason", items = listOf(offered(item(3, position = 1))))))))
        m.askExpress("mason")
        waitForIdle()
        assertEquals(1, onAllNodesWithTag("express:dialog").fetchSemanticsNodes().size)
    }

    @Test
    fun landNowAsksFirstThenSendsTheRightCommand() {
        val m = owner()
        val sent = mutableListOf<Command>()
        m.sender = { c -> sent += c }
        m.askLandNow(LandNowTarget.Task(5))
        assertTrue(sent.isEmpty(), "nothing is sent before the confirm")
        assertEquals(
            "Land #5 now? Its remaining tests run after the merge; a red result raises an alert.",
            LandNowTarget.Task(5).confirmText,
        )
        m.cancelLandNow()
        m.confirmLandNow()
        assertTrue(sent.isEmpty(), "a cancelled ask sends nothing")
        m.askLandNow(LandNowTarget.Task(5))
        m.confirmLandNow()
        assertEquals(5L, sent.single().land_now?.task)
        assertEquals("Landing…", m.landNowLabel(LandNowTarget.Task(5)))
        m.askLandNow(LandNowTarget.Batch(9))
        m.confirmLandNow()
        assertEquals(9L, sent[1].land_now_batch?.batch)
        assertEquals("Landing…", m.landNowLabel(LandNowTarget.Batch(9)))
        assertNull(m.landNowLabel(LandNowTarget.Batch(5)), "a batch's pending state is not a task's")
    }
}
