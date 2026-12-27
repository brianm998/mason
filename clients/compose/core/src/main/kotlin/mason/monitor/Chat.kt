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

/** A `choices` row: the agent's question with a few options (`offer_choices`). */
data class ChatQuestion(
    val question: String,
    val options: List<Option>,
    /** The recommended option's index (the daemon defaults it to 0). */
    val recommended: Int = 0,
    val multiSelect: Boolean = false,
) {
    data class Option(val label: String, val detail: String = "")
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
    /** A `choices` row's question and options. */
    val choices: ChatQuestion? = null,
    /** A `suggestion` row's text: the agent's likely next reply for the owner. */
    val suggestion: String? = null,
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
                "choices" -> m.copy(choices = ChatQuestion(
                    question = meta["question"] as? String ?: m.text,
                    options = (meta["options"] as? List<*>)?.mapNotNull { it as? Map<*, *> }?.map {
                        ChatQuestion.Option(it["label"] as? String ?: "", it["detail"] as? String ?: "")
                    } ?: emptyList(),
                    recommended = (meta["recommended"] as? Number)?.toInt() ?: 0,
                    multiSelect = meta["multi_select"] as? Boolean ?: false,
                ))
                "suggestion" -> m.copy(suggestion = meta["text"] as? String ?: m.text)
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
        /** A question with options; [answered] is the owner message after it, if any. */
        data class Choices(val m: ChatMessage, val answered: ChatMessage? = null) : Row() { override val id get() = m.id }
        data class Notice(val m: ChatMessage) : Row() { override val id get() = m.id }
    }

    fun rows(messages: List<ChatMessage>): List<Row> {
        val latestPlan = messages.lastOrNull { it.kind == "plan" }?.id
        val out = ArrayList<Row>()
        for ((i, m) in messages.withIndex()) {
            when (m.kind) {
                "choices" -> out.add(Row.Choices(m, messages.drop(i + 1).firstOrNull { it.isOwner }))
                "suggestion" -> {}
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

// ---- following the transcript ----

/**
 * Whether the transcript follows new content (s2314), the rules of the Swift `ChatFollow`. It
 * follows while the owner is at the bottom; only a scroll the owner makes up, away from the bottom,
 * stops it, and a change in the content's size never does. While it does not follow, new content
 * shows a Jump to latest button. The view reports what it measures; this decides, so the rule needs
 * no screen to test. Immutable: each step returns the next.
 */
data class ChatFollow(
    val pinned: Boolean = true,
    /** New content arrived while the owner was scrolled up. */
    val showsJump: Boolean = false,
    private val lastOffset: Double? = null,
    private val lastContent: Double? = null,
) {
    /** What [contentChanged] decided: [scroll] go to the bottom now; [showJump] offer the button. */
    data class Change(val follow: ChatFollow, val scroll: Boolean, val showJump: Boolean)

    /**
     * The scroll view measured [offset] (from the content's top), the content's height and the
     * viewport's. A report whose content height changed is the content moving, not the owner, so it
     * decides nothing; so is one that moved down (a scroll to the bottom). Only moving up out of the
     * threshold unpins, and coming back within it pins again.
     */
    fun scrolled(offset: Double, content: Double, viewport: Double): ChatFollow {
        val next = copy(lastOffset = offset, lastContent = content)
        val lo = lastOffset ?: return next
        val lc = lastContent ?: return next
        if (lc != content || lo == offset) return next
        val fromBottom = content - viewport - offset
        return when {
            fromBottom <= THRESHOLD -> next.copy(pinned = true, showsJump = false)
            offset < lo -> next.copy(pinned = false)
            else -> next
        }
    }

    /** Content changed (messages, live text, the working indicator, the queue, a row that grew). */
    fun contentChanged(): Change =
        if (pinned) Change(this, scroll = true, showJump = false) else Change(copy(showsJump = true), scroll = false, showJump = true)

    /** The owner sent (or queued) a message: always go to the bottom and follow (the view scrolls). */
    fun sent(): ChatFollow = copy(pinned = true, showsJump = false)

    /** Jump to latest was pressed: the same as sending. */
    fun jumped(): ChatFollow = sent()

    companion object {
        /** How near the bottom (dp) still counts as at the bottom. */
        const val THRESHOLD: Double = 24.0
    }
}

// ---- composer ----

/** The text field's rules: queued messages, the paste-to-fence rule, Up/Down history. Immutable: each step returns the next. */
data class ChatComposer(
    val draft: String = "",
    val queued: List<Queued> = emptyList(),
    /** The draft as it was before the last paste was fenced, while the owner can undo it. */
    val unfenced: String? = null,
    val nextId: Long = 1,
    /** How many messages the owner has sent or queued since the dialog opened (the transcript goes to the bottom on each). */
    val submitted: Int = 0,
    /** Where Up/Down stand in the history, and the entry they put in the draft. */
    val historyIndex: Int? = null,
    val recalled: String? = null,
    /** The draft holds text that was not delivered; it outlives the dialog. */
    val holdsReturned: Boolean = false,
    /** The part at the start of the draft that was put back: a later return goes after it. */
    val returned: String = "",
) {
    data class Queued(val id: Long, val text: String, /** The `choices` row this answers, if it does. */ val answers: Long? = null)

    /** The composer after a step, the text to send now (null: nothing) and the card it answers. */
    data class Step(val composer: ChatComposer, val send: String? = null, val answers: Long? = null)

    val canSend: Boolean get() = draft.isNotBlank()
    val canUndoFence: Boolean get() = unfenced != null

    /**
     * Return was pressed. `send` is the text to send now, or null: nothing to send, or a turn is
     * in flight and the message waits in the queue.
     */
    fun submit(working: Boolean): Step {
        val t = draft.trim()
        if (t.isEmpty()) return Step(this)
        val cleared = copy(draft = "", unfenced = null, historyIndex = null, recalled = null, submitted = submitted + 1, holdsReturned = false, returned = "")
        return if (working) Step(cleared.copy(queued = queued + Queued(nextId, t), nextId = nextId + 1)) else Step(cleared, t)
    }

    /**
     * An answer to a choices card (a click, or Other's text): sent now, or queued while a turn is in
     * flight, as a typed message is. The draft is left alone.
     */
    fun submitAnswer(text: String, card: Long, working: Boolean): Step {
        val t = text.trim()
        if (t.isEmpty()) return Step(this)
        val next = copy(unfenced = null, historyIndex = null, recalled = null, submitted = submitted + 1)
        return if (working) Step(next.copy(queued = queued + Queued(nextId, t, card), nextId = nextId + 1)) else Step(next, t, card)
    }

    /** Tab: in an empty draft with a suggestion, fill the draft with it (unsent). Null otherwise: Tab keeps its focus behaviour. */
    fun useSuggestion(suggestion: String?): ChatComposer? {
        if (draft.isNotEmpty() || suggestion.isNullOrEmpty()) return null
        return copy(draft = suggestion, historyIndex = null, recalled = null)
    }

    /** The turn ended: the next queued message to send, if any. */
    fun turnEnded(): Step = if (queued.isEmpty()) Step(this) else Step(copy(queued = queued.drop(1)), queued.first().text, queued.first().answers)

    /** A message that waits: the link is down, or the open session is being fetched again. */
    fun enqueue(text: String, answers: Long? = null): ChatComposer = copy(queued = queued + Queued(nextId, text, answers), nextId = nextId + 1)

    /**
     * [text] was not delivered: it goes ahead of whatever was typed since, and after text put back
     * before it unless the owner has edited that. [behind] is what was queued after it.
     */
    fun putBack(text: String, behind: String = ""): ChatComposer {
        val follows = returned.isNotEmpty() && (draft == returned || draft.startsWith("$returned\n"))
        val head = if (follows) "$returned\n$text" else text
        val rest = if (follows) draft.substring(returned.length).removePrefix("\n") else draft
        return copy(
            draft = listOf(head, behind, rest).filter { it.isNotBlank() }.joinToString("\n"),
            holdsReturned = true, returned = head, unfenced = null, historyIndex = null, recalled = null,
        )
    }

    /** What outlives the dialog: a draft holding returned text, then [queued]; typed text alone does not. Null: nothing. */
    fun kept(): ChatComposer? {
        val mine = draft.takeIf { holdsReturned && it.isNotBlank() }
        val texts = listOfNotNull(mine) + queued.map { it.text }
        if (texts.isEmpty()) return null
        return ChatComposer(draft = texts.joinToString("\n"), holdsReturned = true, returned = if (mine != null) returned else "")
    }

    /** [kept] comes back to a new composer, ahead of a seeded draft. */
    fun restore(kept: ChatComposer): ChatComposer =
        copy(draft = listOf(kept.draft, draft).filter { it.isNotBlank() }.joinToString("\n"), holdsReturned = true, returned = kept.returned)

    fun removeQueued(id: Long): ChatComposer = copy(queued = queued.filter { it.id != id })
    fun clearQueue(): ChatComposer = copy(queued = emptyList())

    /**
     * What Up walks through, newest first: the session's `owner` messages (from the transcript, so
     * a reopened dialog has them) and then the messages still queued, with consecutive duplicates
     * removed.
     */
    fun history(messages: List<ChatMessage>): List<String> {
        val all = messages.filter { it.isOwner }.map { it.text } + queued.map { it.text }
        val out = ArrayList<String>()
        for (t in all.asReversed()) {
            if (t.isBlank()) continue
            if (out.lastOrNull() != t) out.add(t)
        }
        return out
    }

    /** Whether the draft is an entry Up or Down put there and the owner has not edited. */
    private val onRecalled: Boolean get() = historyIndex != null && recalled == draft

    private fun at(h: List<String>, i: Int) = copy(historyIndex = i, recalled = h[i], draft = h[i], unfenced = null)

    /**
     * Up: in an empty draft, or one still holding an unedited recalled entry, the next older entry.
     * Null when the key is not the history's (the cursor moves); at the oldest entry it stays there.
     */
    fun historyUp(messages: List<ChatMessage>): ChatComposer? {
        val h = history(messages)
        val i = historyIndex
        val next = when {
            onRecalled && i != null -> i + 1
            draft.isEmpty() -> 0
            else -> return null
        }
        if (next >= h.size) return if (onRecalled) this else null
        return at(h, next)
    }

    /**
     * Down: the next newer entry; past the newest, an empty draft. Only on an unedited recalled
     * entry; otherwise null, and the cursor moves.
     */
    fun historyDown(messages: List<ChatMessage>): ChatComposer? {
        val i = historyIndex
        if (!onRecalled || i == null) return null
        val h = history(messages)
        if (i == 0 || h.isEmpty()) return copy(historyIndex = null, recalled = null, draft = "")
        return at(h, minOf(i - 1, h.size - 1))
    }

    /** Place a drafted first message for the owner to edit; never over what they have typed. */
    fun seed(text: String): ChatComposer = if (draft.isEmpty()) copy(draft = text) else this

    /**
     * The field changed from [old] to [new]. A paste (a multi-line insert) that looks like
     * terminal output is wrapped in a code fence; [undoFence] takes it back.
     */
    fun draftChanged(old: String, new: String): ChatComposer {
        // An emptied field holds nothing that was put back.
        if (new.isBlank() && holdsReturned) return copy(holdsReturned = false, returned = "").draftChanged(old, new)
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
    /**
     * The card that takes clicks: the newest `choices` row, if no owner row follows it and the
     * session is open. Every other card is read-only.
     */
    fun openCard(s: OwnerSessionTranscript): ChatMessage? {
        if (s.ended || s.id == 0L) return null
        val i = s.messages.indexOfLast { it.kind == "choices" }
        if (i < 0 || s.messages.drop(i + 1).any { it.isOwner }) return null
        return s.messages[i]
    }

    /**
     * What Tab puts in an empty composer: the newest `suggestion` row's text, or else the open
     * card's recommended label. Only while no owner row came after it and no turn is in flight.
     */
    fun currentSuggestion(s: OwnerSessionTranscript): String? {
        if (s.working || s.ended) return null
        val ms = s.messages
        val i = ms.indexOfLast { it.kind == "suggestion" || it.kind == "choices" }
        if (i < 0 || ms.drop(i + 1).any { it.isOwner }) return null
        val m = ms[i]
        if (m.kind == "suggestion") return m.suggestion?.trim()?.ifEmpty { null }
        val c = m.choices ?: return null
        if (c.multiSelect || c.recommended !in c.options.indices) return null
        return c.options[c.recommended].label.ifEmpty { null }
    }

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
