// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.*
import kotlin.test.*

/** A planned masond restart (task 2987). A fake clock drives every step: nothing sleeps. */
class RestartNoticeTest {
    private fun restarting(plannedMs: Long = 30_000) =
        Restarting(reason = "update", to = "0123456789abcdef", planned_downtime_ms = plannedMs)

    @Test fun restartingThenDropShowsCountdownNotDaemonDown() {
        val m = MonitorModel()
        m.connected = true
        m.noteRestarting(restarting(), 0)
        m.disconnected(0)
        m.pulse(10_000)
        assertFalse(m.announcer.daemonDown)
        assertEquals("masond restarting (update to 0123456) — back in ~20 s", m.restartBannerText(10_000))
    }

    @Test fun noSpeechBeforeTheGraceEnds() {
        val m = MonitorModel()
        m.connected = true
        m.noteRestarting(restarting(), 0)
        m.disconnected(0)
        // Due at 30 s, grace 15 s: nothing until 45 s.
        m.pulse(44_000)
        assertFalse(m.announcer.daemonDown)
        assertTrue(m.announcer.queue.isEmpty())
        assertNull(m.announcer.speaking)
    }

    @Test fun pastGraceShowsDidNotComeBack() {
        val m = MonitorModel()
        m.connected = true
        m.noteRestarting(restarting(), 0)
        m.disconnected(0)
        m.pulse(46_000)
        assertTrue(m.announcer.daemonDown)
        assertEquals("masond ${m.restarting!!.afterWhat}", "masond did not come back after the update")
        assertNull(m.restartBannerText(46_000))
    }

    @Test fun reconnectToNewDaemonClearsRestarting() {
        val m = MonitorModel()
        m.connected = true
        m.noteRestarting(restarting(), 0)
        m.disconnected(0)
        assertNotNull(m.restarting)
        m.apply(ServerMessage(welcome = Welcome()))
        assertNull(m.restarting)
        assertTrue(m.connected)
        // A later loss is an ordinary one again.
        m.disconnected(100_000)
        m.pulse(116_000)
        assertTrue(m.announcer.daemonDown)
    }
}
