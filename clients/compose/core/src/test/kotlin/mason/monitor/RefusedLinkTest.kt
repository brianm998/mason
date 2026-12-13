// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicInteger
import kotlin.test.*

/** A remote link: the host chosen for an attempt reaches the factory, and a 401 stops the connection. */
class RefusedLinkTest {
    private class Sock(val info: DaemonInfo, val events: SocketEvents, override val refusal: Int?) : MonitorSocket {
        override fun send(text: String) = true
        override fun close() { events.onClosed() }
    }

    private val signal = testSignal
    private fun waitFor(@Suppress("UNUSED_PARAMETER") what: String, f: () -> Boolean) = signal.waitFor(f)

    private val timing = ConnectionTiming(pingEverySeconds = 0.05, stallAfterSeconds = 15.0, watchEverySeconds = 0.02, pauseScale = 0.01)

    @Test fun theChosenHostReachesTheFactoryAndAFailedAttemptIsReported() {
        val opened = CopyOnWriteArrayList<Sock>()
        val ended = CopyOnWriteArrayList<Boolean>()
        // A factory written as an object overrides the host-aware open.
        val factory = object : SocketFactory {
            override fun open(port: Int, events: SocketEvents): MonitorSocket = error("unused")
            override fun open(info: DaemonInfo, events: SocketEvents): MonitorSocket = Sock(info, events, null).also { opened += it; signal.signal() }
        }
        val c2 = MonitorConnection(MonitorModel(MemoryPreferences()), { signal.signal(); DaemonInfo(7000, host = "m.local") }, timing, factory, onAttemptEnd = { ended += it; signal.signal() })
        c2.start()
        waitFor("a socket") { opened.isNotEmpty() }
        assertEquals("m.local", opened[0].info.host)
        assertEquals(7000, opened[0].info.port)
        opened[0].close()
        waitFor("the attempt reported") { ended.isNotEmpty() }
        assertEquals(false, ended[0], "no welcome: the next attempt may try another address")
        c2.stop()
    }

    @Test fun a401StopsTheConnectionAndTellsTheCaller() {
        val opened = AtomicInteger()
        val refused = CopyOnWriteArrayList<Int>()
        val factory = object : SocketFactory {
            override fun open(port: Int, events: SocketEvents): MonitorSocket = error("unused")
            override fun open(info: DaemonInfo, events: SocketEvents): MonitorSocket {
                opened.incrementAndGet()
                return Sock(info, events, 401).also { s -> Thread { events.onClosed() }.start() }
            }
        }
        val c = MonitorConnection(MonitorModel(MemoryPreferences()), { signal.signal(); DaemonInfo(7000, host = "m.local") }, timing, factory, onRefused = { refused += it; signal.signal() })
        c.start()
        waitFor("the refusal") { refused.isNotEmpty() }
        assertEquals(listOf(401), refused.toList())
        // The loop breaks straight after the callback, so no second attempt can have been opened.
        assertEquals(1, opened.get(), "no retry after a revoked token")
    }

    @Test fun aRefusalIsNotDaemonDownButNoAnswerIs() {
        val opened = AtomicInteger()
        val factory = object : SocketFactory {
            override fun open(port: Int, events: SocketEvents): MonitorSocket = error("unused")
            override fun open(info: DaemonInfo, events: SocketEvents): MonitorSocket {
                opened.incrementAndGet(); signal.signal()
                return Sock(info, events, 401).also { Thread { events.onClosed() }.start() }
            }
        }
        val model = MonitorModel(MemoryPreferences())
        val c = MonitorConnection(model, { DaemonInfo(7000) }, timing, factory)
        c.start()
        waitFor("a refused attempt") { model.refusedStatus == 401 }
        assertFalse(model.reconnecting)
        assertTrue(model.announcer.daemonDown.not())
        c.stop()
        // No answer at all: it is a lost connection, and the refusal state is gone.
        model.disconnected(0L)
        assertNull(model.refusedStatus)
        assertTrue(model.reconnecting)
        assertTrue(MonitorModel.isClientRefusal(426) && !MonitorModel.isClientRefusal(500))
    }

    @Test fun anotherHostIsAReplacement() {
        assertTrue(DaemonInfo(1, host = "b").replaces(DaemonInfo(1, host = "a")))
        assertFalse(DaemonInfo(1, host = "a").replaces(DaemonInfo(1, host = "a")))
        assertFalse(DaemonInfo(1).replaces(DaemonInfo(1, host = "a")))
    }
}
