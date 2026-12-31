// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull
import mason.v1.ActiveSession
import mason.v1.Banner
import mason.v1.Command
import mason.v1.CommandResult
import mason.v1.HeaderView
import mason.v1.ServerMessage
import mason.v1.Welcome

/** s432: the health banner's Open session button and the sidebar's Active sessions panel. */
class OwnerSessionTest {
    @Test
    fun thePanelCountsTaskAndHealthSessionsAndHidesAtZero() {
        assertNull(ActiveSessions.title(emptyList()))
        val task = ActiveSession(id = 1, kind = "task", label = "#4 Fix it", working = true)
        val health = ActiveSession(id = 2, kind = "health", label = "Pipeline health", waiting = true)
        assertEquals("Active sessions (2)", ActiveSessions.title(listOf(task, health)))
        assertEquals("replying", ActiveSessions.marker(task))
        assertEquals("waiting for you", ActiveSessions.marker(health))
        assertEquals("", ActiveSessions.marker(ActiveSession(id = 3)))
    }

    @Test
    fun openSessionOpensTheDialogOnThatSession() {
        val m = MonitorModel()
        m.header = HeaderView(banners = listOf(Banner(kind = "health", session = 7, text = "Pipeline health #7: Cancel it?")))
        assertNull(m.ownerSessionDialog)
        m.openOwnerSession(m.header!!.banners[0].session)
        assertEquals(7L, m.ownerSessionDialog)
        m.closeOwnerSession()
        assertNull(m.ownerSessionDialog)
    }

    @Test
    fun aTranscriptIsReadFromTheDaemonsAnswer() {
        val t = OwnerSessionTranscript.parse("""{"session":{"id":7,"kind":"health","state":"open","working":false,"messages":[{"id":1,"role":"agent","text":"hello"}]}}""")
        assertEquals(7L, t.id)
        assertEquals("health", t.kind)
        assertEquals(listOf("hello"), t.messages.map { it.text })
    }

    /** A model with session 7 open on [rows], and the chat commands it sends. */
    private fun chat(sent: MutableList<Command>, vararg rows: String): MonitorModel {
        val m = MonitorModel()
        m.sender = { sent += it }
        m.openOwnerSession(7)
        fetched(m, 7, *rows)
        return m
    }

    private fun fetched(m: MonitorModel, session: Long, vararg rows: String, working: Boolean = false) = m.apply(ServerMessage(result = CommandResult(
        id = "osession:$session", ok = true,
        json = """{"session":{"id":$session,"state":"open","working":$working,"messages":[${rows.joinToString(",")}]}}""",
    )))

    private fun row(id: Int, text: String, kind: String = "owner") = """{"id":$id,"role":"$kind","text":"$text"}"""

    private fun welcome(m: MonitorModel) = m.apply(ServerMessage(welcome = Welcome(version = "test")))

    private fun posts(sent: List<Command>) = sent.filter { it.raw?.path?.endsWith("/messages") == true }

    private fun texts(sent: List<Command>) = posts(sent).map { Codec.json(it.raw!!.json)!!["text"] }

    private fun type(m: MonitorModel, text: String) { m.editChatDraft(text); m.submitChat() }

    @Test
    fun aMessageSentWhileTheLinkIsDownGoesOutAfterTheReconnect() {
        val sent = mutableListOf<Command>()
        val m = chat(sent)
        m.disconnected()
        type(m, "first")
        type(m, "second")
        assertEquals(emptyList(), posts(sent))
        assertEquals(listOf("first", "second"), m.chatComposer.queued.map { it.text })
        assertEquals("", m.chatComposer.draft)
        assertEquals(false, m.ownerSession?.working)

        val before = sent.size
        welcome(m)
        // The session is fetched again first: nothing goes out until it is known.
        assertEquals(listOf("/sessions/7"), sent.drop(before).mapNotNull { it.raw?.path }.filter { it.startsWith("/sessions/") })
        assertEquals(emptyList(), posts(sent))
        fetched(m, 7)
        assertEquals(listOf<Any?>("first"), texts(sent))
        assertEquals(listOf("second"), m.chatComposer.queued.map { it.text })
        fetched(m, 7, row(1, "first"))
        assertEquals(listOf<Any?>("first", "second"), texts(sent), "the next one goes when the turn ends, in order")
        assertEquals(emptyList(), m.chatComposer.queued)
    }

    @Test
    fun aQueuedMessageStaysWithItsSession() {
        val sent = mutableListOf<Command>()
        val m = chat(sent)
        m.disconnected()
        type(m, "for seven")
        m.openOwnerSession(8)
        assertEquals("", m.chatComposer.draft)
        assertEquals(emptyList(), m.chatComposer.queued)
        welcome(m)
        fetched(m, 8)
        assertEquals(emptyList(), posts(sent))
        m.openOwnerSession(7)
        assertEquals("for seven", m.chatComposer.draft)
    }

    @Test
    fun aRefusedOrUnsentMessageReturnsToTheComposer() {
        val sent = mutableListOf<Command>()
        val m = chat(sent)
        type(m, "refused")
        assertEquals(true, m.ownerSession?.working)
        m.editChatDraft("typed since")
        m.apply(ServerMessage(result = CommandResult(id = posts(sent).single().id, ok = false, error = "the agent is still replying")))
        assertEquals("refused\ntyped since", m.chatComposer.draft)
        assertEquals(false, m.ownerSession?.working)
        assertEquals("the agent is still replying", m.ownerSessionError)

        // A connection that has no greeted socket hands nothing over.
        val unsent = MonitorModel()
        MonitorConnection(unsent, { null })
        welcome(unsent)
        unsent.openOwnerSession(7)
        fetched(unsent, 7)
        type(unsent, "nowhere to go")
        assertEquals("nowhere to go", unsent.chatComposer.draft)
        assertEquals(false, unsent.ownerSession?.working)
        assertEquals(emptyList(), unsent.chatComposer.queued)
    }

    @Test
    fun aHandedOverMessageIsComparedAfterTheReconnect() {
        val sent = mutableListOf<Command>()
        // Arrived: the session holds it, so it is neither sent again nor put back.
        val m = chat(sent, row(1, "go on"))
        type(m, "go on")
        m.disconnected()
        welcome(m)
        fetched(m, 7, row(1, "go on"), row(2, "go on"))
        assertEquals("", m.chatComposer.draft)
        assertEquals(1, posts(sent).size)

        // Not arrived, though an identical older one is there: back to the composer, not sent again.
        type(m, "go on")
        m.editChatDraft("and this")
        m.disconnected()
        welcome(m)
        fetched(m, 7, row(1, "go on"), row(2, "go on"))
        assertEquals("go on\nand this", m.chatComposer.draft)
        assertEquals(2, posts(sent).size)

        // Two identical ones on their way and one row: one arrived, the other comes back.
        val two = mutableListOf<Command>()
        val n = chat(two)
        type(n, "again")
        fetched(n, 7) // a stale answer: idle, and without the row yet
        type(n, "again")
        assertEquals(2, posts(two).size)
        n.disconnected()
        welcome(n)
        fetched(n, 7, row(1, "again"))
        assertEquals("again", n.chatComposer.draft)
        assertEquals(2, posts(two).size)
    }

    private fun refuse(m: MonitorModel, c: Command) =
        m.apply(ServerMessage(result = CommandResult(id = c.id, ok = false, error = "the agent is still replying")))

    @Test
    fun returnedTextOutlivesTheDialogAndTypedTextDoesNot() {
        val sent = mutableListOf<Command>()
        val m = chat(sent)
        type(m, "refused")
        refuse(m, posts(sent).single())
        m.closeOwnerSession()
        m.openOwnerSession(7)
        assertEquals("refused", m.chatComposer.draft)
        m.openOwnerSession(8)
        assertEquals("", m.chatComposer.draft)
        m.openOwnerSession(7)
        assertEquals("refused", m.chatComposer.draft)

        m.editChatDraft("")
        m.editChatDraft("only typed")
        m.closeOwnerSession()
        m.openOwnerSession(7)
        assertEquals("", m.chatComposer.draft)
    }

    /** "a" and "b" on their way to session 7, each sent while it looked idle. */
    private fun twoOnTheirWay(sent: MutableList<Command>): MonitorModel {
        val m = chat(sent)
        type(m, "a")
        fetched(m, 7) // a stale answer: idle, and without the row yet
        type(m, "b")
        return m
    }

    @Test
    fun messagesThatComeBackKeepTheirOrder() {
        val sent = mutableListOf<Command>()
        val m = twoOnTheirWay(sent)
        type(m, "queued")
        m.editChatDraft("typed since")
        refuse(m, posts(sent)[0])
        assertEquals("a\nqueued\ntyped since", m.chatComposer.draft)
        refuse(m, posts(sent)[1])
        assertEquals("a\nb\nqueued\ntyped since", m.chatComposer.draft)

        // The same when one comes back on screen and the other after Close, or both after Close.
        for (before in listOf(1, 0)) {
            val posted = mutableListOf<Command>()
            val n = twoOnTheirWay(posted)
            if (before == 1) refuse(n, posts(posted)[0])
            n.closeOwnerSession()
            if (before == 0) refuse(n, posts(posted)[0])
            refuse(n, posts(posted)[1])
            n.openOwnerSession(7)
            assertEquals("a\nb", n.chatComposer.draft, "$before returned before Close")
        }

        // The returned part was edited: the later one goes in front.
        val edited = mutableListOf<Command>()
        val e = twoOnTheirWay(edited)
        refuse(e, posts(edited)[0])
        e.editChatDraft("reworded")
        refuse(e, posts(edited)[1])
        assertEquals("b\nreworded", e.chatComposer.draft)
    }

    @Test
    fun doneAndContinueInMasonEndTheHandOff() {
        val sent = mutableListOf<Command>()
        val m = MonitorModel()
        m.sender = { sent += it }
        m.header = HeaderView(active_sessions = listOf(ActiveSession(id = 7, kind = "task", handoff_app = "Claude")))
        assertEquals("open in Claude", ActiveSessions.marker(m.header!!.active_sessions[0]))
        assertEquals("Claude", m.handoffApp(7))
        fun paths() = sent.mapNotNull { c -> c.raw?.let { "${it.method} ${it.path}" } }
        fun ok(id: String) = m.apply(ServerMessage(result = CommandResult(id = id, ok = true, json = "{}")))

        m.endHandoff(7)
        ok("handoff-done:7")
        assertEquals(listOf("POST /sessions/7/done"), paths())
        assertNull(m.ownerSessionDialog)

        sent.clear()
        m.continueInMason(7)
        assertEquals(listOf("POST /sessions/7/done"), paths())
        assertNull(m.ownerSessionDialog, "the chat waits for the daemon")
        ok("handoff-continue:7")
        assertEquals(7L, m.ownerSessionDialog)
        assertEquals(listOf("POST /sessions/7/done", "GET /sessions/7", "GET /sessions/choices"), paths())
    }
}
