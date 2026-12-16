// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.AttentionItem

/** The Failed page's list (#2986): one item per failed task, with what the task page shows first. The Swift client has the same rules (`FailedList.swift`). */
object FailedItems {
    /** The failed tasks on the Failed page, in the daemon's order. */
    fun of(model: MonitorModel): List<AttentionItem> = model.home?.failed.orEmpty()

    /** What the page shows for one failed task: the same choice as the task page. */
    fun choose(item: AttentionItem): FailedPage =
        FailedPage.choose(item.card != null, item.diagnosing, item.task?.allowed_actions.orEmpty())

    /** "failed 3 min ago". */
    fun ago(item: AttentionItem, now: Long): String = "failed ${Format.duration(item.task?.inState(now) ?: 0L)} ago"
}
