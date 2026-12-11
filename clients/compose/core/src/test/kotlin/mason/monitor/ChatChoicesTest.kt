// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

/** Choices cards, suggestions and Tab in the composer: the same cases as the Swift ChatTests. */
class ChatChoicesTest {
    private fun card(id: Long, multi: Boolean = false, recommended: Int = 1) = ChatMessage.from(mapOf(
        "id" to id, "role" to "tool", "kind" to "choices", "text" to "Which?",
        "meta" to mapOf(
            "question" to "Which?", "recommended" to recommended, "multi_select" to multi,
            "options" to listOf(mapOf("label" to "A", "detail" to "first"), mapOf("label" to "B")),
        ),
    ))

    private fun suggestion(id: Long, text: String) =
        ChatMessage.from(mapOf("id" to id, "role" to "tool", "kind" to "suggestion", "text" to "x", "meta" to mapOf("text" to text)))

    private fun session(vararg m: ChatMessage, working: Boolean = false, state: String = "open") =
        OwnerSessionTranscript(id = 1, state = state, working = working, messages = m.toList())

    private fun owner(id: Long, t: String) = ChatMessage(id, "owner", text = t)

    @Test fun choicesMetaIsParsed() {
        val q = assertNotNull(card(3, multi = true).choices)
        assertEquals("Which?", q.question)
        assertEquals(listOf(ChatQuestion.Option("A", "first"), ChatQuestion.Option("B", "")), q.options)
        assertEquals(1, q.recommended)
        assertTrue(q.multiSelect)
        assertEquals("hi", suggestion(4, "hi").suggestion)
    }

    @Test fun choicesRowCarriesTheOwnerAnswerAndSuggestionRowsAreDropped() {
        val rows = ChatRows.rows(listOf(card(1), suggestion(2, "s"), card(3), owner(4, "A")))
        assertEquals(3, rows.size)
        assertEquals(4L, (rows[0] as ChatRows.Row.Choices).answered?.id)
        assertEquals(4L, (rows[1] as ChatRows.Row.Choices).answered?.id)
        assertNull(ChatRows.rows(listOf(card(1)))[0].let { (it as ChatRows.Row.Choices).answered })
    }

    @Test fun suggestionFallsBackToTheRecommendedLabel() {
        assertEquals("B", ChatControls.currentSuggestion(session(card(1))))
        assertEquals("go", ChatControls.currentSuggestion(session(card(1), suggestion(2, " go "))))
        assertEquals("B", ChatControls.currentSuggestion(session(suggestion(1, "go"), card(2))))
    }

    @Test fun suggestionIsNullAfterAnOwnerRowWhileWorkingOrEndedOrMulti() {
        assertNull(ChatControls.currentSuggestion(session(card(1), owner(2, "A"))))
        assertNull(ChatControls.currentSuggestion(session(card(1), working = true)))
        assertNull(ChatControls.currentSuggestion(session(card(1), state = "ended")))
        assertNull(ChatControls.currentSuggestion(session(card(1, multi = true))))
        assertNull(ChatControls.currentSuggestion(session()))
    }

    @Test fun onlyTheNewestUnansweredCardIsOpen() {
        assertEquals(3L, ChatControls.openCard(session(card(1), card(3)))?.id)
        assertNull(ChatControls.openCard(session(card(1), owner(2, "A"))))
        assertNull(ChatControls.openCard(session(card(1), state = "ended")))
    }

    @Test fun tabFillsAnEmptyDraftAndIsIgnoredOtherwise() {
        val c = assertNotNull(ChatComposer().useSuggestion("B"))
        assertEquals("B", c.draft)
        assertNull(c.useSuggestion("C"))
        assertNull(ChatComposer().useSuggestion(null))
        assertNull(ChatComposer().useSuggestion(""))
        assertNull(ChatComposer(draft = "typed").useSuggestion("B"))
    }

    @Test fun choosingSendsNowOrQueuesWhileWorking() {
        val now = ChatComposer().submitAnswer(" B ", 7, working = false)
        assertEquals("B", now.send)
        assertEquals(7L, now.answers)
        assertEquals(1, now.composer.submitted)
        val q = ChatComposer(draft = "keep").submitAnswer("B", 7, working = true)
        assertNull(q.send)
        assertEquals("keep", q.composer.draft)
        assertEquals(listOf(7L), q.composer.queued.map { it.answers })
        val next = q.composer.turnEnded()
        assertEquals("B", next.send)
        assertEquals(7L, next.answers)
        assertNull(ChatComposer().submitAnswer("  ", 7, working = false).send)
        assertFalse(ChatComposer().submitAnswer("B", 7, false).composer.queued.isNotEmpty())
    }
}
