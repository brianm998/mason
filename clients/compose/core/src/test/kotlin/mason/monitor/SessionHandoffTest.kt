// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.ActiveSession
import mason.v1.Command
import mason.v1.CommandResult
import mason.v1.HeaderView
import mason.v1.ServerMessage
import mason.v1.Welcome
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull
import kotlin.test.assertTrue

/** Task 4276: where an agent session opens. The CLI and the terminal are stubs; nothing is opened. */
class SessionHandoffTest {
    private class Desktop(prefs: Preferences = MemoryPreferences()) {
        val model = MonitorModel(prefs)
        val cli = mutableListOf<List<String>>()
        val terminal = mutableListOf<List<String>>()
        val sent = mutableListOf<Command>()
        val copied = mutableListOf<String>()
        var answer = report()
        var terminalWorks = true
        val paths get() = sent.mapNotNull { c -> c.raw?.let { "${it.method} ${it.path}" } }

        init {
            model.cliPath = "/cli/mason"
            model.sender = { sent += it }
            model.copier = { copied += it }
            model.cliRunner = { argv -> cli += argv; answer }
            model.launcher = { argv -> terminal += argv; terminalWorks }
        }

        fun reply(id: String, json: String = "", ok: Boolean = true, error: String = "") =
            model.apply(ServerMessage(result = CommandResult(id = id, ok = ok, json = json, error = error)))
    }

    private companion object {
        fun report(provider: String = "claude", session: String? = null, code: Int = 0, resumed: Boolean = false, stderr: String = "") = CliResult(
            code,
            """{"provider":"$provider","folder":"/w/a b","prompt":"Read the brief","brief_file":"/nowhere/brief.md","resumed":$resumed""" +
                (session?.let { ""","session":"$it"""" } ?: "") + "}\n",
            stderr,
        )

        const val OPENED = """{"session":{"id":7,"kind":"task","created":true,"draft":"a draft"}}"""
        val HANDOFF = listOf("/cli/mason", "session", "handoff", "7", "--json")
    }

    /** Each way in, as the daemon's answer (or the button) reaches the model. */
    private val waysIn: List<Pair<String, (Desktop) -> Unit>> = listOf(
        "task chat" to { d -> d.reply("osession-open:42", OPENED) },
        "health banner" to { d -> d.model.openSession(7, SessionOrigin.Banner, kind = "health") },
        "panel" to { d -> d.model.openSession(7, SessionOrigin.Panel, kind = "task") },
        "review open" to { d -> d.model.beginReview(); d.model.changeReview { it.copy(openSession = 7) }; d.model.openReviewChat() },
        "get help" to { d -> d.reply("oa-help:42", OPENED) },
        "talk to it" to { d -> d.reply("diagchat:x", OPENED) },
        "history" to { d -> d.reply("osession-reopen:7", OPENED) },
    )

    @Test fun theDefaultIsTheNativeAppAndTheSettingIsKeptAndReachesEveryWindow() {
        val prefs = MemoryPreferences()
        val first = MonitorModel(prefs)
        assertEquals(SessionTarget.NATIVE_APP, first.sessionTarget)
        first.chooseSessionTarget(SessionTarget.MASON)
        assertEquals(SessionTarget.MASON, MonitorModel(prefs).sessionTarget)

        val registry = WindowRegistry(MemoryPreferences())
        val a = registry.open()
        val b = registry.open()
        a.model.chooseSessionTarget(SessionTarget.MASON)
        assertEquals(SessionTarget.MASON, b.model.sessionTarget)
    }

    @Test fun eachWayInRunsTheHandoffWithNativeAppAndOpensTheChatWithMason() {
        for ((name, way) in waysIn) {
            val native = Desktop()
            way(native)
            assertEquals(listOf(HANDOFF), native.cli, name)
            assertNull(native.model.ownerSessionDialog, name)
            assertEquals("Opened in Claude.", native.model.handoffNotice?.text, name)

            val mason = Desktop()
            mason.model.chooseSessionTarget(SessionTarget.MASON)
            way(mason)
            assertTrue(mason.cli.isEmpty(), name)
            assertEquals(7L, mason.model.ownerSessionDialog, name)
            assertNull(mason.model.handoffNotice, name)
        }
    }

    @Test fun sessionsThatNeedMasonsToolsNeverGoToTheApp() {
        for (kind in listOf("newproject", "newproject_plan", "release-setup", "ci-setup", "steps")) {
            val d = Desktop()
            d.model.openSession(7, SessionOrigin.Panel, kind = kind)
            assertTrue(d.cli.isEmpty(), kind)
            assertEquals(7L, d.model.ownerSessionDialog, kind)
        }
        // The steps chat of the Instructions dialog, the release setup card and Make fixes' choice.
        val d = Desktop()
        d.reply("steps-session:1", """{"session":{"id":8}}""")
        d.model.mutateInstructions { it }
        d.model.header = HeaderView(active_sessions = listOf(ActiveSession(id = 9, kind = "release-setup", label = "Release setup: p")))
        d.model.problemSheet = ProblemSheet("p", "k", 1)
        d.reply("problem-answer:p/k", """{"session":11}""")
        assertTrue(d.cli.isEmpty())
        assertEquals(11L, d.model.ownerSessionDialog)
    }

    @Test fun aResumedSessionOffersTheBrief() {
        val d = Desktop()
        d.answer = report(session = "abc", resumed = true)
        d.model.openSession(7, SessionOrigin.Panel)
        assertEquals("Opened in Claude. The session was resumed, so the app was given no prompt.", d.model.handoffNotice?.text)
        d.model.copyBrief()
        assertEquals(listOf("Read the brief"), d.copied)
    }

    @Test fun aMissingAppGoesToTheTerminalAndThenToTheChat() {
        val d = Desktop()
        d.answer = report("codex", session = "a'b", code = 3)
        d.model.openSession(7, SessionOrigin.Banner)
        assertEquals(listOf(listOf("/bin/sh", "-c", "cd '/w/a b' && exec codex resume 'a'\\''b'")), d.terminal)
        assertEquals("The Codex app could not be opened, so this is in a terminal.", d.model.handoffNotice?.text)
        assertNull(d.model.ownerSessionDialog)

        d.terminalWorks = false
        d.model.openSession(7, SessionOrigin.Banner)
        assertEquals("The Codex app and a terminal could not be opened, so this is MASON's chat.", d.model.handoffNotice?.text)
        assertEquals(SessionOrigin.Banner, d.model.handoffNotice?.origin)
        assertEquals(7L, d.model.ownerSessionDialog)
    }

    @Test fun anotherMachineAndOtherFailuresGoToTheChatAndSayWhy() {
        val remote = Desktop()
        remote.model.apply(ServerMessage(welcome = Welcome(version = "t", role = "owner", owner = true)))
        remote.model.openSession(7, SessionOrigin.Panel)
        assertTrue(remote.cli.isEmpty())
        assertEquals(7L, remote.model.ownerSessionDialog)
        assertEquals("The daemon is on another machine, so this is MASON's chat.", remote.model.handoffNotice?.text)

        val failed = Desktop()
        failed.answer = CliResult(1, stderr = "The agent is still replying.\n")
        failed.model.openSession(7, SessionOrigin.Panel)
        assertEquals(7L, failed.model.ownerSessionDialog)
        assertEquals("The app could not be opened (The agent is still replying.), so this is MASON's chat.", failed.model.handoffNotice?.text)
    }

    @Test fun aRunningStepIsConfirmedOnTheTaskPage() {
        val d = Desktop()
        d.answer = CliResult(1, stderr = "the task's step is running; opening a session beside it needs a confirm")
        d.model.openTaskChat(42)
        d.reply("osession-open:42", OPENED)
        assertEquals(42L, d.model.chatStepRunning)
        assertNull(d.model.ownerSessionDialog)
        d.answer = report()
        d.model.openTaskChat(42, confirm = true)
        d.reply("osession-open:42", OPENED)
        assertEquals(HANDOFF + "--confirm", d.cli.last())
    }

    @Test fun aReviewForTheAppStartsNoTurnAndOneThatFallsBackStartsItInTheChat() {
        val d = Desktop()
        fun start() {
            d.model.beginReview()
            d.model.changeReview { it.copy(prompt = "Look.", loaded = true) }
            d.model.startReview()
            d.reply("review-start", """{"session":{"id":7,"kind":"review","created":true}}""")
        }
        start()
        assertEquals("""{"prompt":"Look.","start":false}""", d.sent.first { it.raw?.path == "/sessions/review" }.raw?.json)
        assertEquals(listOf(HANDOFF), d.cli)
        assertEquals(true, d.model.reviewPopup?.handedOff)
        assertTrue(d.paths.none { it.endsWith("/messages") })

        d.answer = CliResult(1, stderr = "no")
        d.model.cancelReview()
        start()
        assertNull(d.model.reviewPopup)
        assertEquals(1, d.paths.count { it == "POST /sessions/7/messages" })
    }
}
