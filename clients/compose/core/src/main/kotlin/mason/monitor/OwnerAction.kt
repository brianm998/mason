// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.CommandResult
import mason.v1.OwnerActionBlock
import mason.v1.OwnerActionItem
import mason.v1.TaskDetailView

/**
 * The page of an owner-action task (#2252, as MonitorCore's `OwnerAction` in Swift): a checklist
 * the owner works through, a Done button on each item not done, and Get help. The view only
 * draws what this decides.
 */
object OwnerAction {
    /** The wait reason the daemon shows for such a task. */
    const val WAIT_TEXT = "owner action"

    /** One row of the checklist. */
    data class Row(
        val name: String,
        /** "secret", "variable" or "step". */
        val kind: String,
        val how: String,
        /** "Encoding: base64", or empty when the value is plain. */
        val encoding: String,
        val verify: String,
        /** "Done", "Present", "Missing" or "Can't verify: tick when done". */
        val chip: String,
        val done: Boolean,
        /** A Done button is offered only while the item is not done. */
        val canTick: Boolean,
        /** Undo is offered when the daemon says the tick can be taken back (#2328). */
        val canUndo: Boolean = false,
        /** 1-based position in the checklist. */
        val number: Int = 0,
        /** The instructions as typed blocks, ready to draw (#2327). */
        val blocks: List<Block> = emptyList(),
    )

    /** A run of text: plain, or an inline `code` span. */
    sealed class Run {
        data class Plain(val text: String) : Run()
        data class Code(val text: String) : Run()
    }

    /** One typed part of an item's instructions, as the card draws it. */
    sealed class Block {
        data class Text(val runs: List<Run>) : Block()
        /** [caption] names host and dir ("on marmot in ~/x"), empty when neither. */
        data class Command(val run: String, val caption: String) : Block()
        data class Edit(val file: String, val action: String, val content: String) : Block()
        data class Content(val label: String, val text: String) : Block()
    }

    /** Splits text into plain and `code` runs. An unmatched backtick and an empty span stay plain. */
    fun inlineRuns(s: String): List<Run> {
        val out = mutableListOf<Run>()
        val plain = StringBuilder()
        fun flush() { if (plain.isNotEmpty()) { out += Run.Plain(plain.toString()); plain.clear() } }
        var i = 0
        while (i < s.length) {
            val j = if (s[i] == '`') s.indexOf('`', i + 1) else -1
            if (j > i + 1) {
                flush()
                out += Run.Code(s.substring(i + 1, j))
                i = j + 1
            } else {
                plain.append(s[i])
                i++
            }
        }
        flush()
        return out
    }

    fun caption(host: String, dir: String): String = when {
        host.isEmpty() && dir.isEmpty() -> ""
        dir.isEmpty() -> "on $host"
        host.isEmpty() -> "in $dir"
        else -> "on $host in $dir"
    }

    fun block(b: OwnerActionBlock): Block = when (b.kind) {
        "command" -> Block.Command(b.run, caption(b.host, b.dir))
        "edit" -> Block.Edit(b.file_, if (b.action == "replace") "replace the file with" else "add these lines", b.text)
        "content" -> Block.Content(b.label, b.text)
        else -> Block.Text(inlineRuns(b.text))
    }

    /** A done card shows only its header unless the owner opened it. */
    fun isCollapsed(r: Row, expanded: Boolean): Boolean = r.done && !expanded

    /** "All done: closes in 12 s" while the close grace runs; null when there is none. */
    fun closingText(closesAtMs: Long, nowMs: Long): String? {
        if (closesAtMs <= 0) return null
        val left = if (closesAtMs > nowMs) (closesAtMs - nowMs + 999) / 1000 else 0
        return "All done: closes in $left s"
    }

    /** The progress line: the closing text during the grace, else "N of M done". */
    fun progressLine(d: TaskDetailView, nowMs: Long): String =
        closingText(d.owner_action_closes_at_ms, nowMs) ?: progressLine(d)

    /** What the page's "Task" section shows: an owner-action task shows the filer's summary only. */
    fun taskText(d: TaskDetailView): String = if (isOwnerAction(d)) d.owner_action_summary else d.body

    fun isOwnerAction(d: TaskDetailView): Boolean = d.owner_action.isNotEmpty()

    fun kind(scope: String): String = when (scope) {
        "manual" -> "step"
        "var" -> "variable"
        else -> "secret"
    }

    /** An item is done when the owner ticked it or the daemon found the value present. */
    fun isDone(i: OwnerActionItem): Boolean = i.ticked || i.status == "ticked" || i.status == "present"

    fun chip(i: OwnerActionItem): String {
        if (i.ticked || i.status == "ticked") return "Done"
        return when (i.status) {
            "present" -> "Present"
            "missing" -> "Missing"
            "cant_verify" -> "Can't verify: tick when done"
            else -> i.status_text.ifEmpty { "Missing" }
        }
    }

    fun rows(d: TaskDetailView): List<Row> = d.owner_action.mapIndexed { n, i ->
        val done = isDone(i)
        Row(
            name = i.name, kind = kind(i.scope), how = i.how,
            encoding = if (i.encode.isEmpty()) "" else "Encoding: ${i.encode}",
            verify = i.verify, chip = chip(i), done = done, canTick = !done,
            canUndo = i.can_untick, number = n + 1, blocks = i.blocks.map(::block),
        )
    }

    fun doneCount(d: TaskDetailView): Int = d.owner_action.count { isDone(it) }

    /** "4 of 13 done". */
    fun progressLine(d: TaskDetailView): String = "${doneCount(d)} of ${d.owner_action.size} done"

    /** The summary line's wait text: "owner action" becomes "owner action: 4 of 13 done". */
    fun summaryText(why: String, d: TaskDetailView): String =
        if (isOwnerAction(d) && why == WAIT_TEXT) "$WAIT_TEXT: ${progressLine(d)}" else why

    /** What the page keeps or drops. A code task keeps everything. */
    data class Controls(
        val skipAllTesting: Boolean,
        val runsOn: Boolean,
        val cpu: Boolean,
        val steps: Boolean,
        val stepSquares: Boolean,
        val cancel: Boolean,
        val addBlocker: Boolean,
    )

    fun controls(d: TaskDetailView): Controls {
        val code = !isOwnerAction(d)
        return Controls(skipAllTesting = code, runsOn = code, cpu = code, steps = code, stepSquares = code, cancel = true, addBlocker = true)
    }

    // ---- commands ----

    data class Request(val method: String, val path: String, val json: String, val id: String)

    private fun body(item: String) = Codec.body(mapOf("item" to item))

    fun tickRequest(task: Long, item: String) =
        Request("POST", "/tasks/$task/tick", body(item), "oa-tick:$task:$item")

    /** Undo: takes a tick back. Its result id is a tick's, so a refusal shows on the same card. */
    fun untickRequest(task: Long, item: String) =
        Request("POST", "/tasks/$task/untick", body(item), "oa-tick:$task:$item")

    fun helpRequest(task: Long, item: String? = null) =
        Request("POST", "/tasks/$task/help", item?.let { body(it) } ?: "{}", "oa-help:$task")

    /** The key of a row's inline refusal. */
    fun errorKey(task: Long, item: String) = "$task:$item"

    /** The (task, item) a tick result id is about. */
    fun parseTickId(id: String): Pair<Long, String>? {
        if (!id.startsWith("oa-tick:")) return null
        val rest = id.removePrefix("oa-tick:")
        val c = rest.indexOf(':')
        if (c < 0) return null
        val t = rest.substring(0, c).toLongOrNull() ?: return null
        return t to rest.substring(c + 1)
    }
}

/** Done on one item: tick it. The daemon's refusal shows on that row. */
fun MonitorModel.tickOwnerItem(task: Long, item: String) {
    ownerActionErrors = ownerActionErrors - OwnerAction.errorKey(task, item)
    val r = OwnerAction.tickRequest(task, item)
    raw(r.method, r.path, id = r.id, json = r.json)
}

/** Undo on one item: take its tick back. */
fun MonitorModel.untickOwnerItem(task: Long, item: String) {
    ownerActionErrors = ownerActionErrors - OwnerAction.errorKey(task, item)
    val r = OwnerAction.untickRequest(task, item)
    raw(r.method, r.path, id = r.id, json = r.json)
}

/** Get help: open the help chat (of one item, or of the whole task) in the chat dialog. */
fun MonitorModel.openOwnerActionHelp(task: Long, item: String? = null) {
    chatOpenError = null
    val r = OwnerAction.helpRequest(task, item)
    raw(r.method, r.path, id = r.id, json = r.json)
}

internal fun MonitorModel.handleOwnerAction(r: CommandResult) {
    OwnerAction.parseTickId(r.id)?.let { (t, item) ->
        val k = OwnerAction.errorKey(t, item)
        ownerActionErrors = if (r.ok) ownerActionErrors - k else ownerActionErrors + (k to r.error)
    }
    if (r.id.startsWith("oa-help:")) {
        val o = if (r.ok) OwnerSessionOpened.parse(r.json) else null
        if (o != null) {
            val task = r.id.removePrefix("oa-help:").substringBefore(':').toLongOrNull() ?: 0L
            openSession(o.id, SessionOrigin.Help(task), kind = o.kind, seed = if (o.created) o.draft else null)
        }
        else if (!r.ok) chatOpenError = r.error
    }
}
