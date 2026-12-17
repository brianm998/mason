// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.Command
import kotlin.test.Test
import kotlin.test.assertEquals

/** A typed number goes out as an absolute limit, not a step. */
class AbsoluteLimitTest {
    @Test fun runnerLimitIsSentAsTheTypedNumber() {
        val m = MonitorModel()
        val sent = mutableListOf<Command>()
        m.sender = { sent += it }
        m.setRunnerLimit("gha", 12)
        assertEquals(1, sent.size)
        assertEquals("gha" to 12, sent[0].set_limit!!.resource to sent[0].set_limit!!.units)
    }

    @Test fun compileLimitIsSentAsTheTypedNumber() {
        val m = MonitorModel()
        val sent = mutableListOf<Command>()
        m.sender = { sent += it }
        m.setCompileLimit(8)
        assertEquals("compile" to 8, sent[0].set_limit!!.resource to sent[0].set_limit!!.units)
    }
}
