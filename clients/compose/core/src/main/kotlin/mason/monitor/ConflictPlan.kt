// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.BatchLine
import mason.v1.TaskLanding

/**
 * #2827: what the landing views say about conflicts between waiting tasks (fields from #2826): a badge per
 * conflict, a "difficult" chip, and the batch's plan note with its held-out count. Pure.
 */
object ConflictPlan {
    /** [text] is the badge, [detail] the evidence for the hover or detail line; never empty. */
    data class Badge(val kind: String, val text: String, val detail: String)

    /** Files as one short phrase: "a.rs", "a.rs, b.rs", "a.rs, b.rs +2". */
    fun filesText(files: List<String>): String {
        val shown = files.take(2).joinToString(", ")
        return if (files.size > 2) "$shown +${files.size - 2}" else shown
    }

    fun badges(i: TaskLanding): List<Badge> = i.conflicts.map { c ->
        val who = c.with.ifEmpty { "base" }
        val files = filesText(c.files)
        val text = when (c.kind) {
            "semantic" -> c.evidence.ifEmpty { "semantic conflict with $who" }
            "resolved" -> if (i.resolved_ahead.isEmpty()) "resolved ahead" else "resolved ahead (${i.resolved_ahead})"
            else -> if (files.isEmpty()) "conflicts with $who" else "conflicts with $who ($files)"
        }
        var detail = "${c.kind.ifEmpty { "conflict" }} with $who"
        if (c.files.isNotEmpty()) detail += " in ${c.files.joinToString(", ")}"
        if (c.evidence.isNotEmpty()) detail += ": ${c.evidence}"
        Badge(c.kind, text, detail)
    }

    /** The "difficult" chip's text with its reason; null when the task is not difficult. */
    fun difficultChip(i: TaskLanding): String? = i.difficult.ifEmpty { null }?.let { "difficult: $it" }

    fun planNote(b: BatchLine): String? = b.plan_note.ifEmpty { null }

    /** "5 held out", null for none. */
    fun heldOutText(b: BatchLine): String? = if (b.held_out == 0) null else "${b.held_out} held out"

    /** The batch line's lines: the held-out count, then the plan note (which names held-out tasks as "#N", linked by the view). */
    fun batchLines(b: BatchLine): List<String> = listOfNotNull(heldOutText(b), planNote(b))
}
