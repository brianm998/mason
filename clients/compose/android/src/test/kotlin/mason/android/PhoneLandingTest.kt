// SPDX-License-Identifier: GPL-3.0-or-later
package mason.android

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.yield
import mason.android.ui.BATCH_ASK_MS
import mason.android.ui.PhoneLandingItem
import mason.android.ui.PhoneQueueItem
import mason.android.ui.followBatch
import mason.android.ui.pageTitle
import mason.android.ui.phoneBatchTasks
import mason.android.ui.phoneItemTarget
import mason.android.ui.phoneLandingItems
import mason.android.ui.phoneQueueItems
import mason.monitor.LandingCards
import mason.monitor.LandingPages
import mason.monitor.MonitorModel
import mason.monitor.Page
import mason.monitor.PhoneNav
import mason.monitor.PhoneScreen
import mason.monitor.canCloseWindow
import mason.monitor.canLandNow
import mason.v1.BatchDetail
import mason.v1.BatchLine
import mason.v1.Command
import mason.v1.FlakyTests
import mason.v1.LandingView
import mason.v1.PlannedGroup
import mason.v1.ProjectLanding
import mason.v1.TaskLanding
import mason.v1.View
import java.io.File

/** Task #4289: the phone's Landing cards, batch page and queue page. Android tests draw nothing, so what
 *  the screens compose is read from the source and their content from the functions they draw. */
class PhoneLandingTest {
    private val page = File("src/main/kotlin/mason/android/ui/PhoneLanding.kt").readText()
    private val screens = File("src/main/kotlin/mason/android/ui/PhoneScreens.kt").readText()

    private fun batch(id: Long, text: String = "verifying", phase: String = "verifying", running: Boolean = true) =
        BatchLine(id = id, project = "alpha", phase = phase, running = running, card_text = text, card_progress = 0.5,
            tasks = listOf(id * 10, id * 10 + 1), allowed_actions = listOf("land_now"))

    @Test fun runningBatchesAreCardsInLandingOrder() {
        val items = phoneLandingItems(LandingView(cards = listOf(
            ProjectLanding(project = "idle"),
            ProjectLanding(project = "alpha", develop_red = "develop red at 0123", batches = listOf(batch(9), batch(4), batch(2, phase = "landed", running = false)),
                items = listOf(TaskLanding(task = 1, status = "queued"), TaskLanding(task = 2, status = "queued"), TaskLanding(task = 3, status = "queued")),
                planned = listOf(PlannedGroup(ordinal = 1, tasks = listOf(1)), PlannedGroup(ordinal = 2, tasks = listOf(2)))),
        ))).map { it.second }
        val batches = items.filterIsInstance<PhoneLandingItem.Batch>().map { it.card }
        // The daemon's order (closest to landing first), not by number, and no finished batch.
        assertEquals(listOf(9L, 4L), batches.map { it.id })
        assertEquals("Batch #9", batches[0].title)
        assertEquals("2 tasks", batches[0].tasks)
        assertEquals(0.5, batches[0].progress)
        assertEquals(listOf("develop red at 0123"), items.filterIsInstance<PhoneLandingItem.Problem>().map { it.problem.line })
        assertEquals(listOf("Next batch", "Then"), items.filterIsInstance<PhoneLandingItem.Planned>().map { it.card.heading })
        assertEquals("+1 more task waiting", items.filterIsInstance<PhoneLandingItem.More>().single().text)
        assertEquals(PhoneLandingItem.Idle("Idle: idle"), items.last())
        val kinds = items.map { it::class.simpleName }
        assertTrue(kinds.indexOf("Problem") < kinds.indexOf("Batch") && kinds.indexOf("Batch") < kinds.indexOf("Planned"))
        assertTrue("is PhoneLandingItem.Batch -> BatchCardRow(item.card)" in page)
    }

    @Test fun flakyTestsAreAWarningLineThatOpensTheList() {
        val items = phoneLandingItems(LandingView(cards = listOf(
            ProjectLanding(project = "alpha", batches = listOf(batch(1)), develop_flaky = FlakyTests(line = "2 flaky tests on develop")),
        ))).map { it.second }
        val line = items.filterIsInstance<PhoneLandingItem.Problem>().single().problem
        assertTrue(line.warning)
        assertFalse(line.attention)
        assertEquals("\u26A0\uFE0E 2 flaky tests on develop", line.line)
        assertTrue("if (item.problem.warning) {" in page && "PhoneFlakyLine(item.problem.line" in page)
        assertTrue("if (p.warning)" in page && "PhoneFlakySheet(it," in page)
    }

    @Test fun tappingABatchCardOpensItsPageAndBackReturns() {
        val card = PhoneLandingItem.Batch("alpha", LandingCards.batchCard(batch(7)))
        val target = phoneItemTarget(card)!!
        assertEquals(LandingCards.batchRoute(7), target)
        assertEquals("Batch #7", pageTitle(target))
        val nav = PhoneNav().select(Page.Landing).select(target)
        assertEquals(PhoneScreen.Detail(target), nav.screen)
        assertEquals(PhoneScreen.Detail(Page.Landing), nav.back().screen)
        assertEquals(LandingCards.queueRoute("alpha"), phoneItemTarget(PhoneLandingItem.More("alpha", "+1 more task waiting")))
        assertNull(phoneItemTarget(PhoneLandingItem.Idle("Idle: x")))
        assertTrue("Modifier.clickable { open(target) }" in page)
        assertTrue("is LandingRoute.Batch -> key(r.id) { PhoneBatchPage(model, r.id, onOpen) }" in screens)
        assertTrue("is LandingRoute.Queue -> PhoneQueuePage(model, r.project, onOpen)" in screens)
        // Home's batch line opens the same page.
        assertTrue("open(LandingCards.batchRoute(id))" in screens)
    }

    @Test fun aBatchPageShowsItsTasksAndStopsAskingWhenItEnds() = runBlocking {
        val model = MonitorModel()
        val sent = mutableListOf<Command>()
        model.sender = { sent += it }
        model.apply(View(landing = LandingView(cards = listOf(ProjectLanding(project = "alpha",
            items = listOf(TaskLanding(task = 70, title = "live title", batch = 7, status = "in_batch")))))))
        // The clock: each pause the page asks for is released by the test.
        val pauses = mutableListOf<Long>()
        val tick = Channel<Unit>()
        val page = launch(start = CoroutineStart.UNDISPATCHED) { followBatch(model, 7) { pauses += it; tick.receive() } }
        fun asked() = sent.count { it.raw?.path == "/batches/7" }
        assertEquals(1, asked())
        model.batchDetail = BatchDetail(batch = batch(7))
        val tasks = phoneBatchTasks(model, model.batchDetail!!).single().items
        assertEquals(listOf(70L, 71L), tasks.map { it.task })
        assertEquals("live title", tasks.first().title)
        tick.send(Unit)
        yield()
        assertEquals(2, asked())
        assertEquals(listOf(BATCH_ASK_MS, BATCH_ASK_MS), pauses)
        model.batchDetail = BatchDetail(batch = batch(7, phase = "landed", running = false))
        tick.send(Unit)
        page.join()
        assertEquals(2, asked())

        // Closing the page (cancelling its effect) stops a batch that still runs.
        model.batchDetail = BatchDetail(batch = batch(7))
        val closed = launch(start = CoroutineStart.UNDISPATCHED) { followBatch(model, 7) { tick.receive() } }
        assertEquals(3, asked())
        closed.cancel()
        closed.join()
        assertFalse(tick.trySend(Unit).isSuccess)
        assertEquals(3, asked())
        assertTrue("LaunchedEffect(id) { followBatch(model, id) }" in this@PhoneLandingTest.page)
        assertTrue(LandingPages.BatchSection.Tasks in LandingPages.batchSections(model.batchDetail!!))
    }

    @Test fun landNowIsOfferedOnlyWhereAllowed() {
        val allowed = TaskLanding(task = 1, status = "queued", allowed_actions = listOf("land_now"))
        val not = TaskLanding(task = 2, status = "queued")
        val group = PlannedGroup(ordinal = 1, tasks = listOf(1), can_close_window = true)
        val card = ProjectLanding(project = "alpha", items = listOf(allowed, not), planned = listOf(group))
        val queue = phoneQueueItems(card).map { it.second }
        assertEquals(listOf(1L, 2L), queue.filterIsInstance<PhoneQueueItem.Task>().map { it.item.task })
        val model = MonitorModel()
        // Not the owner: nothing is offered.
        assertFalse(model.canLandNow(allowed) || model.canLandNow(batch(7)) || model.canCloseWindow(group))
        model.isOwner = true
        assertTrue(model.canLandNow(allowed) && model.canLandNow(batch(7)) && model.canCloseWindow(group))
        assertFalse(model.canLandNow(not))
        assertFalse(model.canLandNow(batch(7, running = false)))
        assertFalse(model.canCloseWindow(PlannedGroup(ordinal = 2)))
        model.readOnlyReason = "old daemon"
        assertFalse(model.canLandNow(allowed) || model.canLandNow(batch(7)) || model.canCloseWindow(group))
        // The pages draw their buttons from those rules.
        assertTrue("LandNowTarget.Task(item.item.task), model.canLandNow(item.item)" in page)
        assertTrue("LandNowTarget.Batch(b.id), model.canLandNow(b)" in page)
        assertTrue("model.canCloseWindow(g) && !leaving" in page)
    }
}
