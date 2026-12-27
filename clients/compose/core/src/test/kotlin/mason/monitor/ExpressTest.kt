// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.BatchLine
import mason.v1.FreezeLine
import mason.v1.LandingView
import mason.v1.ProjectLanding
import mason.v1.TaskLanding
import mason.v1.TestingPauseState
import mason.v1.View
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

/** #2820: the Express dialog model from fixtures: Check all, what Confirm sends, outcome text, the pause screen. */
class ExpressTest {
    private fun item(n: Long, batch: Long = 0) =
        TaskLanding(task = n, key = "#$n", title = "Task $n", project = "mason", status = if (batch == 0L) "queued" else "in_batch", batch = batch, allowed_actions = listOf("land_now"))

    private fun model(red: Boolean = false, frozen: Boolean = false, paused: Boolean = false, offer: Boolean = false): Pair<MonitorModel, MutableList<mason.v1.Command>> {
        val m = MonitorModel().also { it.connected = true; it.isOwner = true }
        val sent = mutableListOf<mason.v1.Command>()
        m.sender = { sent += it }
        val b = BatchLine(id = 7, running = true, tasks = listOf(1L, 2L), phase = if (red) "red" else "running suites", allowed_actions = listOf("land_now"))
        val c = ProjectLanding(
            project = "mason", batches = listOf(b), items = listOf(item(1, 7), item(2, 7), item(3), item(4)),
            offer_testing_pause = offer,
            freezes = if (frozen) listOf(FreezeLine(project = "mason", fix_task = 99)) else emptyList(),
            testing_pause = if (paused) TestingPauseState(active = true, landed = 31, set_size = 84) else null,
        )
        m.apply(View(landing = LandingView(cards = listOf(c))))
        return m to sent
    }

    @Test fun checkAllSelectsEveryListedTask() {
        val (m, _) = model()
        var d = m.expressDialog("mason")!!
        assertEquals(listOf(1L, 2L), d.batchRows.map { it.task })
        assertEquals(listOf(3L, 4L), d.queuedRows.map { it.task })
        assertFalse(d.allChecked)
        d = d.setAll(true)
        assertEquals(setOf(1L, 2L, 3L, 4L), d.checked)
        assertTrue(d.allChecked)
        d = d.setAll(false)
        assertTrue(d.checked.isEmpty())
        assertNotNull(d.blocker)
    }

    @Test fun wholeBatchCheckedSendsOneLandNowBatch() {
        val (m, sent) = model()
        m.askExpress("mason")
        m.expressAsk = m.expressAsk!!.setAll(true).toggle(4)
        m.confirmExpress()
        assertEquals(1, sent.count { it.land_now_batch != null })
        assertEquals(listOf(3L), sent.mapNotNull { it.land_now?.task })
        assertNull(m.expressAsk)
    }

    @Test fun partOfTheBatchSendsOneLandNowPerTask() {
        val (m, sent) = model()
        m.askExpress("mason")
        m.expressAsk = m.expressAsk!!.toggle(1).toggle(4)
        m.confirmExpress()
        assertTrue(sent.none { it.land_now_batch != null })
        assertEquals(listOf(1L, 4L), sent.mapNotNull { it.land_now?.task })
    }

    @Test fun nothingCheckedSendsNothing() {
        val (m, sent) = model()
        m.askExpress("mason")
        m.confirmExpress()
        assertTrue(sent.isEmpty())
    }

    @Test fun outcomeTextPerTask() {
        assertEquals("develop is frozen: only the fix lands", model(frozen = true).first.expressDialog("mason")!!.rows[2].outcome)
        assertEquals("the batch is red: waits for the split", model(red = true).first.expressDialog("mason")!!.rows[0].outcome)
        assertTrue(model().first.expressDialog("mason")!!.rows[0].outcome.contains("lands alone"))
    }

    @Test fun taskPageOpensTheListWithOnlyThatTaskChecked() {
        val (m, sent) = model()
        m.askLandNowFromTask(3)
        assertEquals(ExpressDialog.Screen.LandNow, m.expressAsk?.screen)
        assertEquals(setOf(3L), m.expressAsk?.checked)
        assertTrue(sent.isEmpty())
        m.confirmExpress()
        assertEquals(listOf(3L), sent.mapNotNull { it.land_now?.task })
    }

    @Test fun landNowOnATestingTaskAsksAndConfirmSendsIt() {
        val (m, sent) = model()
        m.askLandNowFromTask(9) // in Testing: no landing card holds it
        assertNull(m.expressAsk)
        assertEquals(LandNowTarget.Task(9), m.landNowAsk)
        assertTrue(sent.isEmpty())
        m.confirmLandNow()
        assertEquals(listOf(9L), sent.mapNotNull { it.land_now?.task })
        assertNull(m.landNowAsk)
    }

    @Test fun pausedCardShowsBannerStateAndOffersEnd() {
        val (m, _) = model(paused = true)
        assertEquals("Resume testing", m.expressLabel(m.landingCard("mason")!!))
        assertTrue(m.expressDialog("mason")!!.pauseActive)
        m.askExpress("mason")
        m.expressChooseEndPause()
        assertEquals("mason", m.resumeTestingAsk?.project)
        assertNull(m.expressAsk)
    }

    @Test fun unpausedCardSaysExpress() {
        val (m, _) = model()
        assertEquals("Express", m.expressLabel(m.landingCard("mason")!!))
    }

    @Test fun askResumeTestingOpensItsOwnDialogAndConfirmSendsOneDelete() {
        val (m, sent) = model(paused = true)
        m.askResumeTesting("mason")
        assertNull(m.expressAsk)
        val d = m.resumeTestingAsk!!
        assertTrue(d.progress.contains("31 of 84 tasks landed"))
        assertEquals(4, d.consequences.size)
        val all = d.consequences.joinToString(" ")
        assertTrue("not landed are tested normally" in all && "keep their owed test debts" in all && "full test of the project starts" in all)
        assertTrue(sent.isEmpty())
        m.confirmResumeTesting()
        assertNull(m.resumeTestingAsk)
        val raw = sent.single().raw!!
        assertEquals("DELETE", raw.method)
        assertEquals("/projects/mason/testing-pause", raw.path)
    }

    @Test fun keepPausedSendsNothing() {
        val (m, sent) = model(paused = true)
        m.askResumeTesting("mason")
        m.cancelResumeTesting()
        assertNull(m.resumeTestingAsk)
        assertTrue(sent.isEmpty())
    }

    @Test fun testingPauseChoiceOpensThePauseDialog() {
        val (m, _) = model(offer = true)
        assertTrue(m.expressEmphasised(m.landingCard("mason")!!))
        m.askExpress("mason")
        m.expressChooseTestingPause()
        assertEquals("mason", m.testingPauseAsk?.project)
        assertNull(m.expressAsk)
    }

    @Test fun cardCarriesExactlyOneExpressButtonForOwners() {
        val (m, _) = model()
        assertEquals(listOf("express"), m.landingCardActions(m.landingCard("mason")!!))
        m.isOwner = false
        assertTrue(m.landingCardActions(m.landingCard("mason")!!).isEmpty())
    }
}
