// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNotNull
import kotlin.test.assertNull

/** s2314: Up/Down history in the composer, the same cases as the Swift ChatTests (s2294). */
class ChatHistoryTest {
    private fun owners(texts: List<String>): List<ChatMessage> = texts.flatMapIndexed { i, t ->
        listOf(ChatMessage(2L * i + 1, "owner", text = t), ChatMessage(2L * i + 2, "agent", text = "reply $i"))
    }

    @Test
    fun upWalksBackNewestFirstAndDownReturnsToAnEmptyDraft() {
        val msgs = owners(listOf("one", "two", "three"))
        var c = ChatComposer()
        c = assertNotNull(c.historyUp(msgs)); assertEquals("three", c.draft)
        c = assertNotNull(c.historyUp(msgs)); assertEquals("two", c.draft)
        c = assertNotNull(c.historyUp(msgs)); assertEquals("one", c.draft)
        // At the oldest, Up stays there.
        c = assertNotNull(c.historyUp(msgs)); assertEquals("one", c.draft)
        c = assertNotNull(c.historyDown(msgs)); assertEquals("two", c.draft)
        c = assertNotNull(c.historyDown(msgs)); assertEquals("three", c.draft)
        c = assertNotNull(c.historyDown(msgs)); assertEquals("", c.draft)
        // Past the newest, Down is the cursor's again.
        assertNull(c.historyDown(msgs))
    }

    @Test
    fun anEditedRecalledDraftIgnoresUpAndDown() {
        val msgs = owners(listOf("one", "two"))
        var c = assertNotNull(ChatComposer().historyUp(msgs))
        c = c.draftChanged(c.draft, c.draft + " more")
        assertNull(c.historyUp(msgs))
        assertNull(c.historyDown(msgs))
        assertEquals("two more", c.draft)
        // Typed text is never replaced either.
        val d = ChatComposer(draft = "typing")
        assertNull(d.historyUp(msgs))
        assertNull(d.historyDown(msgs))
    }

    @Test
    fun historyComesFromTheTranscriptSoItWorksAfterAReopen() {
        // A fresh composer (the dialog reopened) with nothing sent: the transcript's owner messages.
        val c = ChatComposer()
        assertNull(c.historyUp(emptyList()))
        assertEquals("earlier", assertNotNull(c.historyUp(owners(listOf("earlier")))).draft)
    }

    @Test
    fun historyCollapsesConsecutiveDuplicatesAndIncludesTheQueue() {
        val step = ChatComposer(draft = "queued one").submit(working = true)
        assertNull(step.send)
        var c = step.composer
        val msgs = owners(listOf("a", "b", "b", "c", "c"))
        assertEquals(listOf("queued one", "c", "b", "a"), c.history(msgs))
        c = assertNotNull(c.historyUp(msgs)); assertEquals("queued one", c.draft)
        c = assertNotNull(c.historyUp(msgs)); assertEquals("c", c.draft)
        c = assertNotNull(c.historyUp(msgs)); assertEquals("b", c.draft)
    }

    @Test
    fun sendingARecalledEntryStartsTheWalkOver() {
        val msgs = owners(listOf("one", "two"))
        var c = assertNotNull(ChatComposer().historyUp(msgs))
        c = c.submit(working = false).composer
        assertNull(c.historyIndex)
        assertEquals("two", assertNotNull(c.historyUp(msgs)).draft)
    }
}
