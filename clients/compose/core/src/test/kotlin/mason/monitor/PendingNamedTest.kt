// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.*
import java.io.File
import kotlin.test.*

/** Task #2581: a control that waits on masond for a named target (a provider, a device, a setting) is pending from the press. No real clocks: the timeout is driven with an injected `pulse(now)`. */
class PendingNamedTest {
    private fun usage(paused: Boolean) = ServerMessage(view = ViewUpdate(view = View(usage = UsageView(providers = listOf(ProviderStatus(name = "x", availability = if (paused) "paused" else "accepting"))))))
    private fun result(id: String, ok: Boolean, error: String = "") = ServerMessage(result = CommandResult(id = id, ok = ok, error = error))

    private fun fixture(paused: Boolean = true): Pair<MonitorModel, MutableList<Command>> {
        val m = MonitorModel()
        m.connected = true
        m.isOwner = true
        m.apply(usage(paused))
        val sent = mutableListOf<Command>()
        m.sender = { c ->
            // The entry exists, labelled, before the command leaves.
            assertEquals("Resuming…", m.pendingLabel("provider", "x"))
            sent += c
        }
        return m to sent
    }

    @Test fun resumeIsPendingBeforeTheWriteAndEndsOnAViewWithTheProviderUnpaused() {
        val (m, sent) = fixture()
        m.resumeProvider("x")
        assertEquals(1, sent.size)
        assertTrue(m.isPending("provider", "x"))
        m.apply(result(sent[0].id, true))
        assertEquals("Resumed, waiting for the view…", m.pendingLabel("provider", "x"))
        m.apply(usage(true))
        assertTrue(m.isPending("provider", "x"))
        m.apply(usage(false))
        assertFalse(m.isPending("provider", "x"))
    }

    @Test fun aRefusalShowsItsReasonNextToTheControl() {
        val (m, sent) = fixture()
        m.resumeProvider("x")
        m.apply(result(sent[0].id, false, "owner only"))
        assertFalse(m.isPending("provider", "x"))
        assertEquals("owner only", m.namedError("provider", "x"))
        assertNull(m.namedError("provider", "y"))
    }

    @Test fun anUnansweredCommandIsFreedAfter30sByTheInjectedClock() {
        val (m, _) = fixture()
        m.resumeProvider("x")
        val sentAt = m.pending.values.single().sentMs
        m.pulse(sentAt + PendingCommand.ANSWER_TIMEOUT_MS - 1)
        assertTrue(m.isPending("provider", "x"))
        m.pulse(sentAt + PendingCommand.ANSWER_TIMEOUT_MS)
        assertFalse(m.isPending("provider", "x"))
        assertEquals(PendingCommand.TIMEOUT_MESSAGE, m.namedError("provider", "x"))
    }

    @Test fun aDisconnectFreesTheControlAndSaysSo() {
        val (m, _) = fixture()
        m.resumeProvider("x")
        m.disconnected(0)
        assertFalse(m.isPending("provider", "x"))
        assertTrue(m.namedError("provider", "x")!!.startsWith("Not sent"))
    }

    @Test fun otherNamedControlsSayWhatTheyDo() {
        val m = MonitorModel().also { it.connected = true; it.isOwner = true }
        m.sender = {}
        m.revokeDevice(5)
        assertEquals("Revoking…", m.pendingLabel("device", "5"))
        m.runSchedule("nightly")
        assertNotNull(m.pendingLabelForPath("/schedules/run"))
        assertEquals("Working on it…", PendingCommand.namedVerbs("anything_else").first)
    }

    /** Every raw write in Model.kt maps to a named target, so a new command-sending method cannot be silent. */
    @Test fun everyRawWriteInTheModelHasAPendingTarget() {
        val src = listOf("src/main/kotlin/mason/monitor/Model.kt", "core/src/main/kotlin/mason/monitor/Model.kt").map(::File).first { it.exists() }.readText()
        val calls = Regex("""raw\("(POST|PUT|DELETE)",\s*("[^"]*"|[A-Za-z.()]+)""").findAll(src).toList()
        assertTrue(calls.size >= 20, "found only ${calls.size} raw writes: the scan is broken")
        val exempt = setOf("/announce/claim")
        for (c in calls) {
            val (method, arg) = c.destructured
            val path = if (arg.startsWith("\"")) arg.trim('"').replace(Regex("""\$\{[^}]*}|\$[A-Za-z]+"""), "x") else "/x/y"
            if (path in exempt || path.endsWith("/messages")) continue  // the announcer claim and chat messages show their own state
            val t = PendingCommand.describeRaw(method, path)
            assertNotNull(t, "raw $method $path records no pending command")
            assertTrue(PendingCommand.namedVerbs(t.action).first.endsWith("…"), "no verb for ${t.action}")
        }
        // The typed commands that are not about one task all have a target too.
        assertNotNull(PendingCommand.describeNamed(Command(pause = PauseWork(project = "p"))))
        assertNotNull(PendingCommand.describeNamed(Command(set_limit = SetLimit(resource = "llm:a"))))
        assertNull(PendingCommand.describeRaw("GET", "/providers"))
    }
}
