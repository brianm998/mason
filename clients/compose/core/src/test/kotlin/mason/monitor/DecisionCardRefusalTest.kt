// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.*
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

/** A decision-card click never silently does nothing (#2517). No clocks: every time is an injected number. */
class DecisionCardRefusalTest {
    private fun model(): Pair<MonitorModel, MutableList<Command>> {
        val m = MonitorModel()
        val sent = mutableListOf<Command>()
        m.sender = { sent += it }
        m.identity = "brian"
        m.isOwner = true
        return m to sent
    }

    private fun card(refusal: String = "") = DecisionCard(ask = "Which?", hash = "h1", last_refusal = refusal)

    @Test fun everyDescribedActionHasAPlaceItsRefusalIsShown() {
        val commands = listOf(
            Command(cancel = TaskRef(task = 1)),
            Command(retry = Retry(task = 1)),
            Command(approve = ApproveTask(task = 1)),
            Command(approve_hold = ApproveHold(task = 1, diff_hash = "d")),
            Command(reject = Reject(task = 1)),
            Command(explore_anyway = TaskRef(task = 1)),
            Command(answer = Answer(task = 1, answer = "1")),
            Command(diagnose = TaskRef(task = 1)),
            Command(skip = Skip(task = 1, step = "s")),
            Command(skip = Skip(task = 1, all_tests = true)),
            Command(land_now = TaskRef(task = 1)),
            Command(land_now_batch = BatchRef(batch = 3)),
            Command(force = TaskRef(task = 1)),
            Command(unblock = Unblock(task = 1, from = listOf(2))),
            Command(block = Block(task = 1, after = listOf(2))),
            Command(revive = TaskRef(task = 1)),
            Command(defer = TaskRef(task = 1)),
            Command(undefer = TaskRef(task = 1)),
            Command(set_placement = SetPlacement(scope = "task", task = 1, mode = "local")),
        )
        for (c in commands) {
            val (action, _) = assertNotNull(PendingCommand.describe(c))
            assertNotNull(PendingCommand.refusalShownAt(action), "no refusal place for $action")
        }
        assertEquals("decision card", PendingCommand.refusalShownAt("answer"))
    }

    @Test fun aSecondClickSendsNothingAndSaysWhatItWaitsFor() {
        val (m, sent) = model()
        assertTrue(m.answer(7, "2", "h1"))
        assertFalse(m.answer(7, "1", "h1"))
        assertEquals(1, sent.size)
        assertEquals("Still waiting for Sending answer… on this task", m.actionError(7))
    }

    @Test fun readOnlyAndRefusedSendsReturnFalse() {
        val (m, sent) = model()
        m.readOnlyReason = "old daemon"
        assertFalse(m.answer(7, "1", "h1"))
        assertTrue(sent.isEmpty())
        m.readOnlyReason = null
        assertTrue(m.answer(7, "1", "h1"))
        assertEquals(1, sent.size)
    }

    @Test fun onlyThePressedOptionShowsThePendingLabel() {
        val (m, _) = model()
        m.answer(7, "2", "h1")
        assertNull(m.optionPendingLabel(7, 0))
        assertEquals("Sending answer…", m.optionPendingLabel(7, 1))
        assertNull(m.optionPendingLabel(7, 2))
        assertEquals("Sending answer…", m.answerPendingLabel(7))
    }

    @Test fun anUnansweredCommandExpiresAtThirtySeconds() {
        val (m, _) = model()
        m.answer(7, "1", "h1")
        val sentMs = m.pending.values.single().sentMs
        m.expireUnanswered(sentMs + 29_999)
        assertEquals(1, m.pending.size)
        assertNull(m.actionError(7))
        m.expireUnanswered(sentMs + 30_000)
        assertTrue(m.pending.isEmpty())
        assertEquals("No answer from masond in 30 s; press again to resend", m.actionError(7))
        assertTrue(m.answer(7, "1", "h1"), "the control is free again")
    }

    @Test fun acceptedAndNotSentEntriesAreNotExpired() {
        val (m, _) = model()
        m.answer(7, "1", "h1")
        m.answer(8, "1", "h1")
        val a = m.pending.values.first { it.task == 7L }
        val b = m.pending.values.first { it.task == 8L }
        m.pending = m.pending + (a.id to a.copy(stage = PendingStage.ACCEPTED)) + (b.id to b.copy(stage = PendingStage.NOT_SENT))
        m.expireUnanswered(a.sentMs + 1_000_000)
        assertEquals(2, m.pending.size)
    }

    @Test fun aBatchKeyedEntryReportsThroughLastResult() {
        val (m, _) = model()
        m.landNowBatch(3)
        m.expireUnanswered(m.pending.values.single().sentMs + 30_000)
        assertEquals("No answer from masond in 30 s; press again to resend", m.lastResult)
        assertTrue(m.actionErrors.isEmpty())
    }

    @Test fun theCardShowsTheLocalErrorThenTheServedRefusalThenTheLastResult() {
        val (m, _) = model()
        m.lastResult = "result"
        assertEquals("result", m.cardRefusal(7, card()))
        assertEquals("served", m.cardRefusal(7, card("served")))
        m.actionErrors = mapOf(7L to "local")
        assertEquals("local", m.cardRefusal(7, card("served")))
        assertEquals("served", m.cardRefusal(8, card("served")))
    }
}
