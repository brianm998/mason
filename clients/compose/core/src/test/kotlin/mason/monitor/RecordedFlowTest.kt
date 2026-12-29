// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import java.io.File
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertTrue

/**
 * s1782: the Compose client has no driver that talks to a daemon, so the end-to-end exit test
 * records the steps chat's `GET /sessions/{id}` answers (one per provider order) and this reads
 * them with the client's own parser. It does nothing unless `MASON_RECORDED_FLOW` names the
 * directory that script wrote.
 */
class RecordedFlowTest {
    @Test
    fun theStepsChatTranscriptsReadAsTheOwnerSawThem() {
        val dir = System.getenv("MASON_RECORDED_FLOW")?.let(::File) ?: return
        val files = dir.listFiles { f -> f.name.endsWith(".json") }?.sortedBy { it.name }.orEmpty()
        assertEquals(2, files.size, "one recording per provider order in $dir")
        for (f in files) {
            val t = OwnerSessionTranscript.parse(f.readText())
            val what = f.name
            assertEquals("steps", t.kind, what)
            assertTrue(t.messages.any { it.isOwner && it.text.contains("login.keychain-db") }, "$what: the owner's message")
            assertTrue(t.messages.any { it.isAgent && it.text.contains("Noted") }, "$what: the answer after the stop")
            assertTrue(t.messages.any { it.isAgent && it.text.contains("Carried on") }, "$what: the answer after the switch")
            assertTrue(t.messages.any { it.kind == "notice" && it.what == "stopped" }, "$what: the stop notice")
            assertTrue(t.messages.any { it.kind == "notice" && it.what == "settings" }, "$what: the switch notice")
            // The recording is taken after the owner's answer, which ends the steps chat.
            assertEquals("ended", t.state, what)
            assertTrue(t.messages.any { it.text == "the question was answered" }, "$what: why it ended")
            assertFalse(ChatControls.canChangeSettings(t), what)
        }
    }
}
