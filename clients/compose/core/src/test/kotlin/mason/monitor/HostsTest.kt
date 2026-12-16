// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.*
import kotlin.test.*

/** The words of Home's Hosts section and the task page's "Running on" line (#1156); mirrors the Swift `HostsTests`. */
class HostsTest {
    private val running = HostRun(
        task = TaskRow(id = 7, key = "mason #7", title = "Fix the thing", project = "mason", state = "developing", activity = "writing the tests"),
        kind = "agent", name = "develop", host = "node:marmot", since_ms = 1000,
    )
    private val batch = HostRun(kind = "batch", name = "b12", host = "node:marmot")
    private val check = HostRun(
        task = TaskRow(id = 9, key = "mason #9", title = "Other", state = "testing"),
        kind = "check", name = "cargo-workspace", host = "github:macos", since_ms = 61_000, url = "https://github.com/o/r/actions/runs/1",
    )
    private val hosts = listOf(
        HostView(kind = "local", name = "this Mac", status = "held for heat: die 95 °C"),
        HostView(kind = "node", name = "marmot", status = "accepting, 2 of 4 jobs", runs = listOf(running, batch)),
        HostView(kind = "github", name = "GitHub", status = "6 of 20 runners", runs = listOf(check)),
    )

    @Test fun titles() {
        assertEquals(listOf("This Mac", "marmot", "GitHub"), hosts.map { Hosts.title(it) })
    }

    @Test fun idleHostSaysIdle() {
        assertEquals("idle", Hosts.count(hosts[0]))
        assertEquals("2 runs", Hosts.count(hosts[1]))
        assertEquals("1 run", Hosts.count(hosts[2]))
        assertEquals("marmot · 2 runs", Hosts.compactTitle(hosts[1]))
    }

    @Test fun runLineHasStateActivityWhatAndDuration() {
        assertEquals("mason #7 Fix the thing", Hosts.label(running))
        assertEquals("developing: writing the tests · agent develop · 1 min", Hosts.runLine(running, 61_000))
    }

    @Test fun longActivityIsShortenedToOneLine() {
        val r = HostRun(task = TaskRow(id = 1, state = "developing", activity = "x".repeat(200) + "\nsecond line"))
        val line = Hosts.stateLine(r)
        assertFalse(line.contains('\n'))
        assertTrue(line.length <= "developing: ".length + Hosts.ACTIVITY_LIMIT)
        assertTrue(line.endsWith("…"))
    }

    @Test fun aRunWithNoTaskHasNoLink() {
        assertFalse(Hosts.hasLink(batch))
        assertEquals("batch b12", Hosts.label(batch))
        assertEquals("", Hosts.stateLine(batch))
        assertTrue(Hosts.hasLink(running))
    }

    @Test fun visibleRules() {
        assertNull(Hosts.visible(HomeView()))
        assertNull(Hosts.visible(null))
        val one = HomeView(hosts = listOf(HostView(kind = "local", name = "this Mac")))
        assertNull(Hosts.visible(one))
        assertNotNull(Hosts.visible(one, nodesWorthShowing = true))
        assertNotNull(Hosts.visible(one.copy(github = GithubRunList(enabled = true))))
        assertNotNull(Hosts.visible(HomeView(hosts = hosts)))
        assertNull(Hosts.runningOn(emptyList(), 0, known = false))
    }

    @Test fun runningOnLine() {
        assertEquals("Running on: GitHub (check cargo-workspace, 1 min)", Hosts.runningOn(listOf(check), 121_000))
        assertEquals("Running on: not running anywhere now", Hosts.runningOn(emptyList(), 0))
        assertEquals("Running on: marmot (agent develop, 0 s); GitHub (check cargo-workspace, 0 s)",
            Hosts.runningOn(listOf(running, check), 1000))
    }

    @Test fun cardsGroupRunsByTaskAndKeepOtherRunsApart() {
        fun run(id: Long, name: String, since: Long) = HostRun(task = TaskRow(id = id, key = "mason #$id"), kind = "check", name = name, since_ms = since)
        val h = HostView(kind = "node", name = "m", runs = listOf(
            run(9, "a", 5000), HostRun(kind = "batch", name = "b12"), run(7, "develop", 1000), run(9, "b", 2000)))
        val c = Hosts.cards(h)
        assertEquals(listOf(7L, 9L), c.tasks.map { it.row.id })
        assertEquals(listOf("a", "b"), c.tasks[1].runs.map { it.name })
        assertEquals(listOf("b12"), c.other.map { it.name })
        val idle = Hosts.cards(hosts[0])
        assertTrue(idle.tasks.isEmpty() && idle.other.isEmpty())
    }

    @Test fun aRunWithNoStartSortsLastThenByTaskId() {
        fun run(id: Long, since: Long) = HostRun(task = TaskRow(id = id), kind = "check", name = "x", since_ms = since)
        val c = Hosts.cards(HostView(kind = "node", name = "m", runs = listOf(run(5, 0), run(3, 0), run(8, 100))))
        assertEquals(listOf(8L, 3L, 5L), c.tasks.map { it.row.id })
    }
}
