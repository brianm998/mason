// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.TaskRow
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue

/** #1046: the answer request from (option, context) and (Other, context), the choice a failed task's page makes, and the row badge. */
class DiagnosisCardTest {
    @Test
    fun anAnswerRequestFromAnOptionAndContext() {
        assertEquals(AnswerRequest("2", "the flaky one"), AnswerRequest.option(1, "  the flaky one \n"))
    }

    @Test
    fun anEmptyContextIsOmitted() {
        assertEquals("", AnswerRequest.option(0, "   ").context)
        assertNull(contextText(" \n"))
        assertEquals("", AnswerRequest.multi("1,3", "").context)
    }

    @Test
    fun otherSendsFreeTextAndTheContext() {
        assertEquals(AnswerRequest("use X", "because Y"), AnswerRequest.other(" use X ", "because Y"))
        assertEquals("", AnswerRequest.other("use X", "")?.context)
        assertNull(AnswerRequest.other("  ", "because Y"))
    }

    @Test
    fun aFailedPageChoosesCardDiagnosingOrButtons() {
        val acts = listOf("retry", "cancel", "open_session", "diagnose")
        assertEquals(FailedPage.Card, FailedPage.choose(true, false, listOf("answer") + acts))
        assertEquals(FailedPage.Diagnosing, FailedPage.choose(false, true, listOf("retry")))
        assertEquals(FailedPage.Buttons(true), FailedPage.choose(false, false, acts))
        assertEquals(FailedPage.Buttons(false), FailedPage.choose(false, false, listOf("retry")))
    }

    @Test
    fun otherActionsIsCollapsedWithACardAndOpenSessionStaysVisible() {
        assertTrue(FailedPage.Card.otherActionsCollapsed)
        assertTrue(FailedPage.Diagnosing.otherActionsCollapsed)
        assertFalse(FailedPage.Buttons(true).otherActionsCollapsed)
        for (a in listOf("retry", "cancel", "skip_all_tests")) assertTrue(FailedPage.Card.hidesUnderOther(a))
        assertFalse(FailedPage.Card.hidesUnderOther("open_session"))
        assertFalse(FailedPage.Buttons(true).hidesUnderOther("retry"))
    }

    @Test
    fun theDiagnosingLineAndTheRowBadge() {
        assertEquals("Diagnosing on Opus medium… started just now", diagnosingLine(0, "Opus medium", 0))
        assertTrue(diagnosingLine(1_000, "", 181_000).endsWith("ago"))
        assertEquals("diagnosis ready", diagnosisBadge("ready"))
        assertEquals("diagnosing", diagnosisBadge("running"))
        assertNull(diagnosisBadge(""))
        assertEquals("idle · diagnosis ready", QueueWait.line(TaskRow(activity = "idle", diagnosis = "ready")))
    }

    @Test
    fun aDecisionCardMarksOwnerOptionsWithTheBadgeAndPreface() {
        val card = mason.v1.DecisionCard(
            ask = "Why?", hash = "x",
            options = listOf(mason.v1.CardOption(label = "You", who = "owner"), mason.v1.CardOption(label = "Mason", who = "mason")),
        )
        assertEquals("YOU DO THIS", OwnerStepsRules.youDoThisBadge(card.options[0]))
        assertNull(OwnerStepsRules.youDoThisBadge(card.options[1]))
        assertTrue(OwnerStepsRules.cardPreface(card)!!.startsWith("Options marked YOU DO THIS"))
        assertTrue(OwnerStepsRules.opensDialog(card.options[0]))
        assertFalse(OwnerStepsRules.opensDialog(card.options[1]))
    }

    /** Task 4302: an answered card that waits says what was picked and offers only a change of mind. */
    @Test
    fun aCardThatWaitsOffersTheOtherOptionsAndStoppingTheWait() {
        val card = mason.v1.DecisionCard(
            ask = "Hold?",
            options = listOf(mason.v1.CardOption(label = "Hold"), mason.v1.CardOption(label = "Change")),
            waiting = mason.v1.CardWait(option = 1, tasks = listOf(9L), text = "Option 1 chosen, waits for #9 to land"),
        )
        val item = card.item(task = 3)
        kotlin.test.assertTrue("Option 1 chosen, waits for #9 to land" in item.texts)
        kotlin.test.assertEquals(setOf("option:2", "other", "drop_wait"), item.actions.toSet())
        kotlin.test.assertTrue(card.isChosen(0))
        kotlin.test.assertFalse(card.isChosen(1))
        kotlin.test.assertFalse(card.copy(waiting = null).isChosen(0))
        kotlin.test.assertTrue(card.item(task = 3, owner = false).actions.isEmpty())
        val m = MonitorModel(MemoryPreferences())
        m.connected = true
        val sent = mutableListOf<mason.v1.Command>()
        m.sender = { sent += it }
        m.dropWait(3)
        val a = kotlin.test.assertNotNull(sent.single().answer)
        kotlin.test.assertTrue(a.cancel_wait)
        kotlin.test.assertEquals(3L, a.task)
        kotlin.test.assertEquals("", a.answer)
        kotlin.test.assertEquals("Dropping the wait…", m.pendingLabel(3L, "answer"))
    }
}
