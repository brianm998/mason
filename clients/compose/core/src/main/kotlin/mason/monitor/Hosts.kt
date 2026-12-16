// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.HomeView
import mason.v1.HostRun
import mason.v1.HostView
import mason.v1.TaskRow

/** A host's cards: one per task (its runs there), and the runs no task owns. */
data class HostCards(val tasks: List<HostTaskRuns>, val other: List<HostRun>)

/** One task and its runs on one host. */
data class HostTaskRuns(val row: TaskRow, val runs: List<HostRun>)

/**
 * Where work runs (#1156): the words for Home's Hosts section and the task page's "Running on" line. Pure, a port of
 * the Swift `Hosts`. The data is `HomeView.hosts` and `TaskDetailView.running_on`; an older daemon sends neither,
 * and then nothing is shown.
 */
object Hosts {
    /** An activity longer than this is cut, with an ellipsis, to keep a row on one line. */
    const val ACTIVITY_LIMIT = 60

    /** "This Mac", the node's name, "GitHub". */
    fun title(h: HostView): String = when (h.kind) {
        "local" -> "This Mac"
        "github" -> "GitHub"
        else -> h.name.ifEmpty { h.kind }
    }

    /**
     * The hosts to draw, or null when the section is hidden: an older daemon sent none, or no host has a run, there
     * are no nodes and GitHub runs are off (a single-machine install).
     */
    fun visible(home: HomeView?, nodesWorthShowing: Boolean = false): List<HostView>? {
        if (home == null || home.hosts.isEmpty()) return null
        val anyRun = home.hosts.any { it.runs.isNotEmpty() }
        val hasNodes = nodesWorthShowing || home.hosts.any { it.kind == "node" }
        return if (anyRun || hasNodes || home.github?.enabled == true) home.hosts else null
    }

    /** "idle", or "3 runs" / "1 run". */
    fun count(h: HostView): String =
        if (h.runs.isEmpty()) "idle" else "${h.runs.size} ${if (h.runs.size == 1) "run" else "runs"}"

    /** One line of a host's header on a phone: "marmot · 2 runs". */
    fun compactTitle(h: HostView): String = "${title(h)} · ${count(h)}"

    /** A task's activity cut to one line. */
    fun shorten(s: String, limit: Int = ACTIVITY_LIMIT): String {
        val one = s.split('\n', '\r').firstOrNull { it.isNotEmpty() } ?: ""
        val t = one.trim { it == ' ' || it == '\t' }
        if (t.length <= limit) return t
        return t.take(maxOf(limit - 1, 1)).trim { it == ' ' || it == '\t' } + "…"
    }

    /** "agent develop", "check cargo-workspace". */
    fun what(r: HostRun): String = listOf(r.kind, r.name).filter { it.isNotEmpty() }.joinToString(" ")

    /** The task's key and title, "mason #12 Fix the thing"; a run no task owns shows its label. */
    fun label(r: HostRun): String {
        val t = r.task
        if (t != null && t.id != 0L) return "${t.key} ${t.title}".trim()
        return what(r)
    }

    /** True when the row's label opens a task. */
    fun hasLink(r: HostRun): Boolean = (r.task?.id ?: 0L) != 0L

    /** The task's pipeline state in words ("developing"), then its activity on one line. */
    fun stateLine(r: HostRun): String {
        val t = r.task
        if (t == null || !hasLink(r)) return ""
        val state = t.state.replace('_', ' ')
        return listOf(state, shorten(t.activity)).filter { it.isNotEmpty() }.joinToString(": ")
    }

    /** How long it has run: "4 min"; empty when its start is not known. */
    fun duration(r: HostRun, now: Long): String {
        if (r.since_ms <= 0) return ""
        return Format.duration(if (now > r.since_ms) now - r.since_ms else 0)
    }

    /** The row's text after the link: "developing: writing tests · agent develop · 4 min". */
    fun runLine(r: HostRun, now: Long): String {
        val parts = mutableListOf(stateLine(r))
        if (hasLink(r)) parts.add(what(r))
        parts.add(duration(r, now))
        return parts.filter { it.isNotEmpty() }.joinToString(" · ")
    }

    /**
     * A host's cards: one per task (its runs on this host, in the daemon's order), ordered by the earliest run start
     * (a run with no start last, then by task id); the runs no task owns (a batch, a debt payment, a lease) apart,
     * in the daemon's order.
     */
    fun cards(h: HostView): HostCards {
        val groups = LinkedHashMap<Long, Pair<TaskRow, MutableList<HostRun>>>()
        val other = mutableListOf<HostRun>()
        for (r in h.runs) {
            val t = r.task
            if (t == null || !hasLink(r)) { other.add(r); continue }
            groups.getOrPut(t.id) { t to mutableListOf() }.second.add(r)
        }
        fun start(g: Pair<TaskRow, List<HostRun>>): Long =
            g.second.map { it.since_ms }.filter { it > 0 }.minOrNull() ?: Long.MAX_VALUE
        val tasks = groups.values.sortedWith(compareBy({ start(it) }, { it.first.id }))
            .map { HostTaskRuns(it.first, it.second) }
        return HostCards(tasks, other)
    }

    /**
     * The task page's line: "Running on: marmot (agent develop, 4 min); GitHub (check x, 1 min)"; "not running
     * anywhere now" with none. Null when the daemon is too old to say.
     */
    fun runningOn(runs: List<HostRun>, now: Long, known: Boolean = true): String? {
        if (!known) return null
        if (runs.isEmpty()) return "Running on: not running anywhere now"
        return "Running on: " + runs.joinToString("; ") { runningOnEntry(it, now) }
    }

    /** "<host> (<kind> <name>, <duration>)". */
    fun runningOnEntry(r: HostRun, now: Long): String {
        val inner = listOf(what(r), duration(r, now)).filter { it.isNotEmpty() }.joinToString(", ")
        return "${hostName(r.host)} ($inner)"
    }

    /** `local`, `node:<name>`, `github:<runs_on>` as "This Mac", the name, "GitHub". */
    fun hostName(host: String): String = when {
        host == "local" -> "This Mac"
        host.startsWith("node:") -> host.removePrefix("node:")
        host.startsWith("github") -> "GitHub"
        else -> host
    }
}
