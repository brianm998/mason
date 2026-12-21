// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.Command
import mason.v1.ServerMessage
import mason.v1.Welcome
import kotlin.test.Test
import kotlin.test.assertEquals

class ModelPriorityTest {
    @Test fun setPriorityBuildsTheCommand() {
        val m = MonitorModel()
        val sent = mutableListOf<Command>()
        m.sender = { sent += it }
        m.identity = "brian"
        m.apply(ServerMessage(welcome = Welcome(protocol = 1, owner = true)))
        m.setPriority(12, "urgent")
        assertEquals(1, sent.size)
        assertEquals(12L, sent[0].set_task_priority!!.task)
        assertEquals("urgent", sent[0].set_task_priority!!.priority)
    }
}
