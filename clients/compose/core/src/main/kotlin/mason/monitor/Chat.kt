// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.OwnerMessage

// The owner chat's logic (s1661), with no window: the message model of #1620, the markdown the
// transcript draws, the composer's rules, the header line and the picker. The dialog in the app
// only draws what these say, so tests cover every rule without a screen. The names and rules are
// those of the Swift MonitorCore (Chat.swift).

// ---- messages ----

data class ChatTool(val name: String, val input: String)

data class ChatEdit(
    val path: String,
    val tool: String,
    /** null for a Write (a new file). */
    val old: String?,
    val new: String,
    val truncated: Boolean,
)

data class ChatPlanItem(val text: String, /** `pending`, `doing` or `done`. */ val status: String)

data class ChatStatus(
    val account: String = "",
    val provider: String = "",
    val model: String = "",
    val contextUsed: Double? = null,
    val contextWindow: Double? = null,
    val inputTokens: Double? = null,
    val outputTokens: Double? = null,
    val costUSD: Double? = null,
) {
    /** Used / window, 0..1, null when either is unknown. */
    val contextFill: Double?
        get() {
            val u = contextUsed ?: return null
            val w = contextWindow ?: return null
            return if (w > 0) minOf(1.0, maxOf(0.0, u / w)) else null
        }
}

/**
 * One stored message of the chat, whatever the provider: `kind` is `owner`, `agent`, `tool`,
 * `edit`, `plan`, `status` or `notice`; the typed field of its kind carries the `meta`.
 */
data class ChatMessage(
    val id: Long,
    /** The older field: `owner`, `agent`, or `tool` for every other kind. */
    val role: String,
    val kind: String = role,
    val text: String = "",
    val atMs: Long = 0,
    val tool: ChatTool? = null,
    val edit: ChatEdit? = null,
    val plan: List<ChatPlanItem> = emptyList(),
    val status: ChatStatus? = null,
    /** A notice's `what`: `stopped`, `ended`, `retry`, `interrupted`, `failed`, `settings`, `reopened`. */
    val what: String = "",
    /** The row's `meta` object as the daemon sent it (a notice's details: the New Project wizard reads them). */
    val meta: Map<*, *> = emptyMap<String, Any?>(),
) {
    val isOwner: Boolean get() = kind == "owner"
    val isAgent: Boolean get() = kind == "agent"

    companion object {
        /** From a row of `GET /sessions/{id}`, whose `meta` is an object. */
        fun from(o: Map<*, *>): ChatMessage {
            val role = o["role"] as? String ?: ""
            val kind = (o["kind"] as? String)?.ifEmpty { null } ?: role
            return withMeta(
                ChatMessage((o["id"] as? Number)?.toLong() ?: 0, role, kind, o["text"] as? String ?: "", (o["at_ms"] as? Number)?.toLong() ?: 0),
                o["meta"] as? Map<*, *> ?: emptyMap<String, Any?>(),
            )
        }

        /** From a pushed `OwnerMessage`, whose `meta` is a JSON string. */
        fun from(m: OwnerMessage): ChatMessage =
            withMeta(
                ChatMessage(m.id, m.role, m.kind.ifEmpty { m.role }, m.text, m.at_ms),
                (if (m.meta.isEmpty()) null else Codec.json(m.meta)) ?: emptyMap<String, Any?>(),
            )

        private fun withMeta(m: ChatMessage, meta: Map<*, *>): ChatMessage {
            return withKind(m.copy(meta = meta), meta)
        }

        private fun withKind(m: ChatMessage, meta: Map<*, *>): ChatMessage {
            fun num(v: Any?): Double? = (v as? Number)?.toDouble()
            return when (m.kind) {
                "tool" -> m.copy(tool = ChatTool(meta["name"] as? String ?: "", meta["input"] as? String ?: ""))
                "edit" -> m.copy(edit = ChatEdit(
                    path = meta["path"] as? String ?: "", tool = meta["tool"] as? String ?: "",
                    old = meta["old"] as? String, new = meta["new"] as? String ?: "",
                    truncated = meta["truncated"] as? Boolean ?: false,
                ))
                "plan" -> m.copy(plan = (meta["items"] as? List<*>)?.mapNotNull { it as? Map<*, *> }?.map {
                    ChatPlanItem(it["text"] as? String ?: "", it["status"] as? String ?: "pending")
                } ?: emptyList())
                "status" -> {
                    val c = meta["context"] as? Map<*, *> ?: emptyMap<String, Any?>()
                    val t = meta["tokens"] as? Map<*, *> ?: emptyMap<String, Any?>()
                    m.copy(status = ChatStatus(
                        account = meta["account"] as? String ?: "", provider = meta["provider"] as? String ?: "",
                        model = meta["model"] as? String ?: "",
                        contextUsed = num(c["used"]), contextWindow = num(c["window"]),
                        inputTokens = num(t["input"]), outputTokens = num(t["output"]), costUSD = num(t["cost_usd"]),
                    ))
                }
                "notice" -> m.copy(what = meta["what"] as? String ?: "")
                else -> m
            }
        }
    }
}

/**
 * What the transcript draws, in order: stale `plan` rows and every `status` row are not rows
 * (the header and the checklist show them), an `edit` folds into the `tool` row before it.
 */
object ChatRows {
    sealed class Row {
        abstract val id: Long
        data class Owner(val m: ChatMessage) : Row() { override val id get() = m.id }
        data class Agent(val m: ChatMessage) : Row() { override val id get() = m.id }
        /** A tool call, with the edit it made if one follows. */
        data class Tool(val m: ChatMessage, val edit: ChatMessage? = null) : Row() { override val id get() = m.id }
        data class Edit(val m: ChatMessage) : Row() { override val id get() = m.id }
        data class Plan(val m: ChatMessage) : Row() { override val id get() = m.id }
        data class Notice(val m: ChatMessage) : Row() { override val id get() = m.id }
    }

    fun rows(messages: List<ChatMessage>): List<Row> {
        val latestPlan = messages.lastOrNull { it.kind == "plan" }?.id
        val out = ArrayList<Row>()
        for (m in messages) {
            when (m.kind) {
                "owner" -> out.add(Row.Owner(m))
                "agent" -> out.add(Row.Agent(m))
                "tool" -> out.add(Row.Tool(m))
                "edit" -> {
                    val last = out.lastOrNull()
                    if (last is Row.Tool && last.edit == null) out[out.size - 1] = last.copy(edit = m) else out.add(Row.Edit(m))
                }
                "plan" -> if (m.id == latestPlan) out.add(Row.Plan(m))
                "status" -> {}
                else -> out.add(Row.Notice(m))
            }
        }
        return out
    }

    /** One line for a collapsed `tool` row: "Edit · Sources/App.swift" or "Bash · cargo test". */
    fun toolLine(m: ChatMessage): String {
        val t = m.tool ?: return m.text
        val input = t.input.split("\n").firstOrNull { it.isNotEmpty() } ?: ""
        val clipped = if (input.length > 100) input.take(100) + "…" else input
        return if (clipped.isEmpty()) t.name else "${t.name} · $clipped"
    }
}

// ---- diff ----

data class DiffLine(val kind: Kind, val text: String) {
    enum class Kind { CONTEXT, REMOVED, ADDED }
}

object ChatDiff {
    data class Lines(val lines: List<DiffLine>, val more: Int)

    /**
     * A compact diff of an edit: the lines both sides share at the start and end are cut to one
     * line of context, the middle is the old lines removed and the new ones added. At most
     * [limit] lines; `more` says how many were left out.
     */
    fun lines(old: String?, new: String, limit: Int = 14): Lines {
        val n = new.split("\n")
        val o = old?.split("\n") ?: emptyList()
        var head = 0
        while (old != null && head < o.size && head < n.size && o[head] == n[head]) head++
        var tail = 0
        while (old != null && tail < o.size - head && tail < n.size - head && o[o.size - 1 - tail] == n[n.size - 1 - tail]) tail++
        val all = ArrayList<DiffLine>()
        if (head > 0) all.add(DiffLine(DiffLine.Kind.CONTEXT, o[head - 1]))
        o.subList(head, o.size - tail).forEach { all.add(DiffLine(DiffLine.Kind.REMOVED, it)) }
        n.subList(head, n.size - tail).forEach { all.add(DiffLine(DiffLine.Kind.ADDED, it)) }
        if (tail > 0) all.add(DiffLine(DiffLine.Kind.CONTEXT, o[o.size - tail]))
        return if (all.size <= limit) Lines(all, 0) else Lines(all.take(limit), all.size - limit)
    }
}

// ---- markdown ----

sealed class ChatBlock {
    data class Heading(val level: Int, val text: String) : ChatBlock()
    data class Paragraph(val text: String) : ChatBlock()
    data class ListBlock(val ordered: Boolean, val items: List<String>) : ChatBlock()
    /** A fenced block: shown in monospace with a Copy button. */
    data class Code(val language: String, val text: String) : ChatBlock()
}

object ChatMarkdown {
    private fun spaces(s: String) = s.trim { it == ' ' || it == '\t' }

    /**
     * Split a message into headings, paragraphs, lists and fenced code. Inline markup (bold,
     * italic, inline code, links) stays in the text for the view to style. An unclosed fence
     * (the agent is still writing) is a code block up to the end.
     */
    fun blocks(text: String): List<ChatBlock> {
        val out = ArrayList<ChatBlock>()
        val para = ArrayList<String>()
        var listOrdered = false
        var items: MutableList<String>? = null
        fun flushPara() { if (para.isNotEmpty()) { out.add(ChatBlock.Paragraph(para.joinToString("\n"))); para.clear() } }
        fun flushList() { items?.let { out.add(ChatBlock.ListBlock(listOrdered, it.toList())); items = null } }

        val lines = text.split("\n")
        var i = 0
        while (i < lines.size) {
            val line = lines[i]
            val t = spaces(line)
            if (t.startsWith("```")) {
                flushPara(); flushList()
                val lang = spaces(t.drop(3))
                val body = ArrayList<String>()
                i++
                while (i < lines.size && !spaces(lines[i]).startsWith("```")) { body.add(lines[i]); i++ }
                out.add(ChatBlock.Code(lang, body.joinToString("\n")))
                i++
                continue
            }
            val h = if (t.isEmpty()) null else heading(t)
            val item = if (t.isEmpty() || h != null) null else listItem(t)
            when {
                t.isEmpty() -> { flushPara(); flushList() }
                h != null -> { flushPara(); flushList(); out.add(ChatBlock.Heading(h.first, h.second)) }
                item != null -> {
                    flushPara()
                    if (items != null && listOrdered != item.first) flushList()
                    if (items == null) { items = ArrayList(); listOrdered = item.first }
                    items!!.add(item.second)
                }
                items != null && line.first().isWhitespace() -> {
                    // A wrapped line of the item above.
                    val l = items!!
                    if (l.isNotEmpty()) l[l.size - 1] = l[l.size - 1] + " " + t
                }
                else -> { flushList(); para.add(line) }
            }
            i++
        }
        flushPara(); flushList()
        return out
    }

    private fun heading(t: String): Pair<Int, String>? {
        val hashes = t.takeWhile { it == '#' }.length
        if (hashes !in 1..6 || t.getOrNull(hashes) != ' ') return null
        return hashes to spaces(t.drop(hashes + 1))
    }

    private fun listItem(t: String): Pair<Boolean, String>? {
        for (m in listOf("- ", "* ", "+ ")) if (t.startsWith(m)) return false to t.drop(2)
        val digits = t.takeWhile { it.isDigit() }
        if (digits.isEmpty() || digits.length > 9) return null
        val rest = t.drop(digits.length)
        if (rest.startsWith(". ") || rest.startsWith(") ")) return true to rest.drop(2)
        return null
    }
}

// ---- composer ----

/** The text field's rules: queued messages, the paste-to-fence rule, recall. Immutable: each step returns the next. */
data class ChatComposer(
    val draft: String = "",
    val queued: List<Queued> = emptyList(),
    val lastSent: String = "",
    /** The draft as it was before the last paste was fenced, while the owner can undo it. */
    val unfenced: String? = null,
    val nextId: Long = 1,
) {
    data class Queued(val id: Long, val text: String)

    /** The composer after a step, and the text to send now (null: nothing). */
    data class Step(val composer: ChatComposer, val send: String? = null)

    val canSend: Boolean get() = draft.isNotBlank()
    val canUndoFence: Boolean get() = unfenced != null

    /**
     * Return was pressed. `send` is the text to send now, or null: nothing to send, or a turn is
     * in flight and the message waits in the queue.
     */
    fun submit(working: Boolean): Step {
        val t = draft.trim()
        if (t.isEmpty()) return Step(this)
        val cleared = copy(draft = "", unfenced = null, lastSent = t)
        return if (working) Step(cleared.copy(queued = queued + Queued(nextId, t), nextId = nextId + 1)) else Step(cleared, t)
    }

    /** The turn ended: the next queued message to send, if any. */
    fun turnEnded(): Step = if (queued.isEmpty()) Step(this) else Step(copy(queued = queued.drop(1)), queued.first().text)

    fun removeQueued(id: Long): ChatComposer = copy(queued = queued.filter { it.id != id })
    fun clearQueue(): ChatComposer = copy(queued = emptyList())

    /** Up in an empty composer brings back the last message; null when it does not. */
    fun recall(): ChatComposer? = if (draft.isEmpty() && lastSent.isNotEmpty()) copy(draft = lastSent) else null

    /** Place a drafted first message for the owner to edit; never over what they have typed. */
    fun seed(text: String): ChatComposer = if (draft.isEmpty()) copy(draft = text) else this

    /**
     * The field changed from [old] to [new]. A paste (a multi-line insert) that looks like
     * terminal output is wrapped in a code fence; [undoFence] takes it back.
     */
    fun draftChanged(old: String, new: String): ChatComposer {
        var p = 0
        while (p < old.length && p < new.length && old[p] == new[p]) p++
        var s = 0
        while (s < old.length - p && s < new.length - p && old[old.length - 1 - s] == new[new.length - 1 - s]) s++
        val inserted = new.substring(p, new.length - s)
        if (!inserted.contains("\n") || !ChatPaste.looksLikeTerminalOutput(inserted)) {
            return copy(draft = new, unfenced = if (new != draft) null else unfenced)
        }
        val before = new.substring(0, p)
        val after = new.substring(new.length - s)
        val text = before + (if (before.isEmpty() || before.endsWith("\n")) "" else "\n") + ChatPaste.fence(inserted) +
            (if (after.isEmpty()) "" else (if (after.startsWith("\n")) "" else "\n") + after)
        return copy(draft = text, unfenced = new)
    }

    fun undoFence(): ChatComposer = unfenced?.let { copy(draft = it, unfenced = null) } ?: this
}

object ChatPaste {
    fun fence(text: String): String = "```\n${text.trimEnd()}\n```\n"

    /**
     * Whether pasted text reads as terminal output rather than prose: at least two lines, no
     * fence of its own, and a prompt line first or at least half of its lines look like output
     * (indented, `file:line:` references, build and test words, escape codes).
     */
    fun looksLikeTerminalOutput(text: String): Boolean {
        if (text.contains("```")) return false
        val lines = text.split("\n").filter { it.isNotBlank() }
        if (lines.size < 2) return false
        if (isPrompt(lines[0])) return true
        return lines.count(::outputLine) * 2 >= lines.size
    }

    private fun isPrompt(l: String) = listOf("$ ", "% ", "❯ ", "➜ ").any { l.startsWith(it) }

    private val words = listOf(
        "error", "warning", "Compiling ", "Running ", "Finished ", "Traceback", "thread '", "FAIL", "PASS",
        "test ", "===", "---", "at ", "Exception", "panicked", "npm ", "Build ", "ok ",
    )

    private val reference = Regex("""^\S+:\d+(:\d+)?[:\s]""")

    private fun outputLine(l: String): Boolean {
        if (l.startsWith("    ") || l.startsWith("\t") || l.contains("\u001B[")) return true
        if (isPrompt(l)) return true
        if (words.any { l.startsWith(it) || (l.lowercase().startsWith(it.lowercase()) && it.length > 4) }) return true
        return reference.containsMatchIn(l)
    }
}

// ---- controls and header ----

object ChatControls {
    /** Stop (and Esc) are offered while a turn is in flight in a session that is still open. */
    fun canStop(s: OwnerSessionTranscript) = s.working && !s.ended

    /** Esc stops a turn when one is in flight; otherwise it closes the dialog. */
    fun escapeStops(s: OwnerSessionTranscript) = canStop(s)

    /** The owner can write (a message sent now is queued while a turn is in flight). */
    fun canWrite(s: OwnerSessionTranscript) = !s.ended && s.id != 0L

    /** End session is for an open session, working or not. */
    fun canEnd(s: OwnerSessionTranscript) = !s.ended && s.id != 0L

    /** Account, model, effort and access change between turns only. */
    fun canChangeSettings(s: OwnerSessionTranscript) = !s.ended && !s.working && s.id != 0L

    /** The agent's partial text is drawn as its bubble while there is some. */
    fun showsPartial(s: OwnerSessionTranscript) = s.working && s.partial.isNotEmpty()

    /** A working indicator: while the turn runs and no partial text shows, which is always the case for an adapter without deltas. */
    fun showsWorking(s: OwnerSessionTranscript) = s.working && (s.partial.isEmpty() || !s.caps.textDeltas)
}

object ChatHeader {
    fun accessLabel(access: String) = if (access == "write") "can edit" else "read-only"

    /**
     * "#12 Fix it · claude · sonnet · read-only · 42% context". [title] is the task's title (the
     * view looks it up); a health session reads "Pipeline health".
     */
    fun line(s: OwnerSessionTranscript, title: String = ""): String {
        val parts = ArrayList<String>()
        val t = s.task
        if (s.kind == "health") parts.add("Pipeline health")
        else if (s.kind == "review") parts.add("Pipeline review")
        else if (t != null) parts.add(if (title.isEmpty()) "#$t" else "#$t $title")
        else parts.add("Session")
        if (s.provider.isNotEmpty()) parts.add(s.provider)
        val st = s.latestStatus
        val model = listOf(st?.model ?: "", s.model).firstOrNull { it.isNotEmpty() } ?: ""
        if (model.isNotEmpty()) parts.add(model)
        parts.add(accessLabel(s.access))
        st?.contextFill?.let { parts.add("${Math.round(it * 100)}% context") }
        return parts.joinToString(" · ")
    }
}

// ---- picker ----

/** `GET /sessions/choices`: what the header's picker offers. */
data class ChatChoices(val accounts: List<Account> = emptyList(), val defaultAccess: String = "read_only") {
    data class Account(
        val name: String,
        val provider: String,
        val billing: String,
        val defaultModel: String,
        val models: List<String>,
        val effortLevels: List<String>,
        val readOnly: Boolean,
    ) {
        /** "work (claude)". */
        val label: String get() = if (provider.isEmpty()) name else "$name ($provider)"
    }

    data class AccessOption(val value: String, val label: String, val enabled: Boolean)

    fun account(name: String): Account? = accounts.firstOrNull { it.name == name }

    /** The models of the session's account; "" (the account's default) first. */
    fun models(account: String): List<String> = listOf("") + (account(account)?.models ?: emptyList())

    fun effortLevels(account: String): List<String> = listOf("") + (account(account)?.effortLevels ?: emptyList())

    /** `read_only` is offered only where the adapter has such a mode. */
    fun accessOptions(account: String): List<AccessOption> {
        val ro = account(account)?.readOnly ?: true
        return listOf(
            AccessOption("read_only", ChatHeader.accessLabel("read_only"), ro),
            AccessOption("write", ChatHeader.accessLabel("write"), true),
        )
    }

    companion object {
        fun parse(json: String): ChatChoices {
            val o = Codec.json(json) ?: return ChatChoices()
            fun strings(v: Any?) = (v as? List<*>)?.filterIsInstance<String>() ?: emptyList()
            return ChatChoices(
                accounts = (o["accounts"] as? List<*>)?.mapNotNull { it as? Map<*, *> }?.map {
                    Account(
                        name = it["account"] as? String ?: "", provider = it["provider"] as? String ?: "",
                        billing = it["billing"] as? String ?: "", defaultModel = it["default_model"] as? String ?: "",
                        models = strings(it["models"]), effortLevels = strings(it["effort_levels"]),
                        readOnly = it["read_only"] as? Boolean ?: true,
                    )
                } ?: emptyList(),
                defaultAccess = o["default_access"] as? String ?: "read_only",
            )
        }

        fun modelLabel(m: String, defaultModel: String): String =
            if (m.isEmpty()) (if (defaultModel.isEmpty()) "default model" else "default ($defaultModel)") else m

        /** The body of `POST /sessions/{id}/settings`: only the keys given, sorted. A model or effort of "" goes back to the default. */
        fun settingsBody(account: String? = null, model: String? = null, effort: String? = null, access: String? = null): String {
            val o = sortedMapOf<String, Any?>()
            account?.let { o["account"] = it }
            model?.let { o["model"] = it }
            effort?.let { o["effort"] = it }
            access?.let { o["access"] = it }
            return Codec.body(o)
        }
    }
}

// ---- history ----

/** An entry of `GET /sessions?state=all`. */
data class SessionHistoryEntry(
    val id: Long,
    val task: Long?,
    val kind: String,
    val state: String,
    val provider: String,
    val model: String,
    val endedMs: Long,
    val lastMs: Long,
) {
    val ended: Boolean get() = state == "ended"

    val label: String
        get() {
            val what = if (kind == "health") "Pipeline health" else if (kind == "review") "Pipeline review" else (task?.let { "#$it" } ?: "Session")
            val via = listOf(provider, model).filter { it.isNotEmpty() }.joinToString(" ")
            return if (via.isEmpty()) what else "$what · $via"
        }

    companion object {
        /** Entries of a `{"sessions": [...]}` answer, newest activity first. */
        fun list(json: String): List<SessionHistoryEntry> {
            val rows = (Codec.json(json)?.get("sessions") as? List<*>)?.mapNotNull { it as? Map<*, *> } ?: return emptyList()
            fun n(v: Any?) = (v as? Number)?.toLong() ?: 0L
            return rows.map {
                SessionHistoryEntry(
                    id = n(it["id"]), task = (it["task"] as? Number)?.toLong(), kind = it["kind"] as? String ?: "",
                    state = it["state"] as? String ?: "", provider = it["provider"] as? String ?: "",
                    model = it["model"] as? String ?: "", endedMs = n(it["ended_ms"]), lastMs = n(it["last_activity_ms"]),
                )
            }.sortedByDescending { it.lastMs }
        }

        /** Only the ended ones: the open ones are in the Active sessions panel. */
        fun ended(json: String): List<SessionHistoryEntry> = list(json).filter { it.ended }
    }
}
