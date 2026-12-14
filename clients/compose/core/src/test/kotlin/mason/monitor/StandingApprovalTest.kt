// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.Approval
import mason.v1.Command
import mason.v1.CommandResult
import mason.v1.ServerMessage
import mason.v1.Welcome
import java.time.ZoneId
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue

/** #2498: Always allow, its confirmation and Settings > Approvals as the model sees them; the clock is always passed in. */
class StandingApprovalTest {
    private fun ownerModel(owner: Boolean = true): Pair<MonitorModel, MutableList<Command>> {
        val m = MonitorModel()
        val sent = mutableListOf<Command>()
        m.sender = { sent += it }
        m.apply(ServerMessage(welcome = Welcome(protocol = 2, owner = owner)))
        return m to sent
    }

    private fun hold(lines: List<String>, hash: String = "abc123") = Approval(kind = "hold", lines = lines, diff_hash = hash)

    @Test fun eachDurationSendsItsHoursAndNullForUntilOff() {
        val want = listOf(
            StandingDuration.HOUR1 to "{\"hours\":1}", StandingDuration.HOURS4 to "{\"hours\":4}",
            StandingDuration.HOURS8 to "{\"hours\":8}", StandingDuration.HOURS24 to "{\"hours\":24}",
            StandingDuration.WEEK1 to "{\"hours\":168}", StandingDuration.UNTIL_OFF to "{\"hours\":null}",
        )
        assertEquals(StandingDuration.HOURS4, StandingDuration.DEFAULT)
        for ((d, body) in want) {
            val (m, sent) = ownerModel()
            m.askStandingApproval("mason", d)
            assertTrue(sent.isEmpty(), "nothing is sent before the confirmation")
            m.confirmStandingApproval()
            assertEquals(1, sent.size)
            assertEquals("POST", sent.last().raw!!.method)
            assertEquals("/projects/mason/standing-approval", sent.last().raw!!.path)
            assertEquals(body, sent.last().raw!!.json)
            assertEquals(body, d.body)
            assertNull(m.standingAsk)
        }
    }

    @Test fun cancelSendsNothing() {
        val (m, sent) = ownerModel()
        m.askStandingApproval("mason", StandingDuration.WEEK1)
        m.cancelStandingApproval()
        m.confirmStandingApproval()
        assertTrue(sent.isEmpty())
        assertNull(m.standingAsk)
    }

    @Test fun aViewerCannotAskOrTurnOff() {
        val (m, sent) = ownerModel(owner = false)
        m.askStandingApproval("mason")
        m.confirmStandingApproval()
        m.clearStandingApproval("mason")
        assertTrue(sent.isEmpty())
    }

    @Test fun turnOffIsOneDeleteWithNoConfirmation() {
        val (m, sent) = ownerModel()
        m.clearStandingApproval("mason")
        assertEquals("DELETE", sent.last().raw!!.method)
        assertEquals("/projects/mason/standing-approval", sent.last().raw!!.path)
    }

    @Test fun theButtonIsHiddenForAWeakeningOrUnreadableWait() {
        val protectedOnly = hold(listOf("touches crates/daemon/src/protect.rs (a gate file). Decide: approve only if this change is intended. Diff: git diff"))
        assertTrue(StandingRules.coverable(protectedOnly))
        val weak = hold(listOf("touches crates/x.rs (a guard)", "removed assertion at crates/engine/tests/m.rs:3 (assert_eq)"))
        assertEquals(StandingRules.WEAKENING_REASON, StandingRules.whyNot(weak))
        val unreadable = hold(listOf("its change could not be read (no such ref)"), hash = "unreadable")
        assertFalse(StandingRules.coverable(unreadable))
        assertFalse(StandingRules.coverable(Approval(kind = "proposed")))
    }

    @Test fun theDialogNamesTheProjectTheDurationAndWhereToUndo() {
        val zone = ZoneId.of("UTC")
        // 2026-12-12 10:00 UTC, a Saturday.
        val now = 1_797_069_600_000L
        val t = StandingAsk("mason", StandingDuration.HOURS4).confirmText(now, zone)
        assertTrue(t.startsWith("Stop asking about changes to MASON's own rules in mason for 4 hours?"), t)
        assertTrue("will land without asking until Sat 14:00." in t, t)
        assertTrue("Changes that weaken a check will still ask." in t, t)
        assertTrue("Settings > Approvals" in t, t)
        val off = StandingAsk("mason", StandingDuration.UNTIL_OFF).confirmText(now, zone)
        assertTrue("until you turn it off" in off, off)
        assertTrue("Settings > Approvals" in off, off)
    }

    @Test fun theCountdownUsesTheGivenClock() {
        val g = StandingApproval("mason", "brian", 0, 10_000_000)
        val twoTen = (2 * 3600 + 10 * 60) * 1000L
        assertEquals("2h 10m left", g.remaining(10_000_000 - twoTen))
        assertEquals("2m left", g.remaining(10_000_000 - 90_000))
        assertEquals("ending now", g.remaining(10_000_000))
        assertEquals("Standing approval on: mason, 2h 10m left", g.notice(10_000_000 - twoTen))
        assertEquals("until turned off", StandingApproval("p", "b", 0, null).remaining(5))
    }

    @Test fun theStateComesFromTheSelfView() {
        val (m, _) = ownerModel()
        m.apply(ServerMessage(result = CommandResult(id = "standing-list", ok = true,
            json = """{"standing_approvals":[{"project":"mason","on":true,"by":"brian","at":5,"expires_at":null}]}""")))
        assertEquals("brian", m.standingApproval("mason")?.by)
        assertNull(m.standingApproval("mason")?.expiresAt)
        m.apply(ServerMessage(result = CommandResult(id = "standing-list", ok = true, json = """{"standing_approvals":[]}""")))
        assertTrue(m.standingApprovals.isEmpty())
    }

    @Test fun aRefusalIsShownAndTheSetAnswerReloads() {
        val (m, sent) = ownerModel()
        m.apply(ServerMessage(result = CommandResult(id = "standing-set", ok = false, error = "not the owner")))
        assertEquals("not the owner", m.standingNotice)
        m.apply(ServerMessage(result = CommandResult(id = "standing-set", ok = true)))
        assertEquals("/self", sent.last().raw!!.path)
    }

    @Test fun theListIsReadEveryFifteenSecondsWhileConnected() {
        val (m, sent) = ownerModel()
        m.pulse(1_000_000)
        val reads = { sent.count { it.raw?.path == "/self" } }
        val first = reads()
        m.pulse(1_000_000 + MonitorModel.STANDING_EVERY_MS - 1)
        assertEquals(first, reads())
        m.pulse(1_000_000 + MonitorModel.STANDING_EVERY_MS)
        assertEquals(first + 1, reads())
    }
}
