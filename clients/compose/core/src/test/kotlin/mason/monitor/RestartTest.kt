// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.*
import kotlin.test.*

/** Decision 1447: no one-click Retry on a running step; the dialog's answer carries the confirmation. */
class RestartTest {
    private val sent = mutableListOf<Command>()

    private fun model() = MonitorModel().also {
        it.connected = true
        it.isOwner = true
        it.sender = { c -> sent += c }
    }

    @Test fun aRunningStepAsksBeforeAnythingIsSent() {
        val m = model()
        m.pressRetry(7, "developing", 3)
        assertTrue(sent.isEmpty())
        assertEquals(RestartAsk(7, "developing", 3), m.restartAsk)
        assertTrue("throws away" in m.restartAsk!!.confirmText)
        m.confirmRestart()
        assertNull(m.restartAsk)
        assertEquals(listOf(true), sent.map { it.retry!!.restart })
        assertEquals(3L, sent[0].retry!!.seen)
    }

    @Test fun cancellingSendsNothing() {
        val m = model()
        m.pressRetry(7, "testing", 3)
        m.cancelRestart()
        m.confirmRestart()
        assertTrue(sent.isEmpty())
    }

    @Test fun aFailedTaskIsRetriedAtOnce() {
        val m = model()
        m.pressRetry(7, "failed", 3)
        assertNull(m.restartAsk)
        assertEquals(listOf(false), sent.map { it.retry!!.restart })
    }
}
