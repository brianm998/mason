// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.ActiveSession
import mason.v1.SessionUpdate

/**
 * The owner's chat with an agent (s364) as the dialog shows it (s1661: every message kind, the
 * live text and the session's provider, model and access). The daemon does the work; this reads
 * what it says. The same names as the Swift MonitorCore type.
 */
data class OwnerSessionTranscript(
    val id: Long = 0,
    val task: Long? = null,
    val kind: String = "",
    val state: String = "",
    val working: Boolean = false,
    /** "Claude" or "Codex" while the session is handed off to that app; "" otherwise. */
    val handoffApp: String = "",
    val account: String = "",
    val provider: String = "",
    val model: String = "",
    val effort: String = "",
    /** `read_only` or `write`. */
    val access: String = "read_only",
    val caps: Caps = Caps(),
    /** The agent's text so far in the turn ("" when none). */
    val partial: String = "",
    val messages: List<ChatMessage> = emptyList(),
) {
    /** What the session's adapter can do (`caps` of `GET /sessions/{id}`). */
    data class Caps(
        val textDeltas: Boolean = false,
        val resume: Boolean = false,
        val planReports: Boolean = false,
        val readOnly: Boolean = true,
        val modelOnResume: Boolean = false,
    )

    val ended: Boolean get() = state == "ended"

    /** The newest row's id the transcript has (0 when none). */
    val newestId: Long get() = messages.maxOfOrNull { it.id } ?: 0

    /** The newest `status` row's figures, if any turn reported them. */
    val latestStatus: ChatStatus? get() = messages.lastOrNull { it.kind == "status" }?.status

    /** The newest `plan` row: shown as one checklist, the rows before it are stale. */
    val latestPlan: ChatMessage? get() = messages.lastOrNull { it.kind == "plan" }

    /** What [apply] made of a pushed update: the new transcript, and false when rows are missing. */
    data class Applied(val transcript: OwnerSessionTranscript, val contiguous: Boolean)

    /**
     * Apply a pushed `SessionUpdate` (rows by id: a stored row replaces the one it changes, a new
     * one is added). `contiguous` is false when rows between what the transcript has and what
     * the update follows are missing: the caller fetches the session again.
     */
    fun apply(u: SessionUpdate): Applied {
        if (id == 0L || u.session != id) return Applied(this, true)
        val gap = u.messages.isNotEmpty() && u.after > newestId
        val rows = messages.toMutableList()
        for (m in u.messages) {
            val row = ChatMessage.from(m)
            val at = rows.indexOfFirst { it.id == row.id }
            if (at >= 0) rows[at] = row else rows.add(row)
        }
        rows.sortBy { it.id }
        val st = when {
            u.working && state == "open" -> "working"
            !u.working && state == "working" -> "open"
            else -> state
        }
        return Applied(copy(messages = rows, partial = u.partial, working = u.working, state = st), !gap)
    }

    companion object {
        /** From the body of `GET /sessions/{id}` (or the `session` of an open or settings answer). */
        fun parse(json: String): OwnerSessionTranscript {
            val s = (Codec.json(json)?.get("session") as? Map<*, *>) ?: return OwnerSessionTranscript()
            val c = s["caps"] as? Map<*, *>
            return OwnerSessionTranscript(
                id = (s["id"] as? Number)?.toLong() ?: 0,
                task = (s["task"] as? Number)?.toLong(),
                kind = s["kind"] as? String ?: "",
                state = s["state"] as? String ?: "",
                working = s["working"] as? Boolean ?: false,
                handoffApp = (s["handoff"] as? Map<*, *>)?.get("app") as? String ?: "",
                account = s["account"] as? String ?: "",
                provider = s["provider"] as? String ?: "",
                model = s["model"] as? String ?: "",
                effort = s["effort"] as? String ?: "",
                access = (s["access"] as? String)?.ifEmpty { null } ?: "read_only",
                partial = s["partial"] as? String ?: "",
                caps = if (c == null) Caps() else Caps(
                    textDeltas = c["text_deltas"] as? Boolean ?: false,
                    resume = c["resume"] as? Boolean ?: false,
                    planReports = c["plan_reports"] as? Boolean ?: false,
                    readOnly = c["read_only"] as? Boolean ?: true,
                    modelOnResume = c["model_on_resume"] as? Boolean ?: false,
                ),
                messages = (s["messages"] as? List<*>)?.mapNotNull { it as? Map<*, *> }?.map { ChatMessage.from(it) } ?: emptyList(),
            )
        }
    }
}

/** The answer of opening (or reopening) a session: its id, the drafted first message and whether it is new. */
data class OwnerSessionOpened(val id: Long, val draft: String, val created: Boolean, val kind: String = "") {
    companion object {
        fun parse(json: String): OwnerSessionOpened? {
            val s = (Codec.json(json)?.get("session") as? Map<*, *>) ?: return null
            val id = (s["id"] as? Number)?.toLong() ?: return null
            return OwnerSessionOpened(id, s["draft"] as? String ?: "", s["created"] as? Boolean ?: false, s["kind"] as? String ?: "")
        }
    }
}

/** The sidebar's panel of open owner sessions (s432). */
object ActiveSessions {
    /** The panel's title; null when no session is open (the panel is hidden). */
    fun title(sessions: List<ActiveSession>): String? =
        if (sessions.isEmpty()) null else "Active sessions (${sessions.size})"

    /** The marker beside a session: replying, waiting for the owner, or none. */
    fun marker(s: ActiveSession): String = when {
        s.handoff_app.isNotEmpty() -> "open in ${s.handoff_app}"
        s.working -> "replying"
        s.waiting -> "waiting for you"
        else -> ""
    }
}
