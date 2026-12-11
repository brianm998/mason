// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.TaskRow

/**
 * Task #2221 (mirror of the Swift sidebar cards, #2218): what a sidebar task card shows and how its meta
 * line gives way. Pure: the view adds the clock, the bar and the links.
 */
object SidebarCard {
    /** The gap between two cards, the same at every width. */
    const val GAP = 6.0
    /** The selected card's accent ring. */
    const val RING = 2.0

    /** Everything a sidebar row showed, now on (or under) its card. */
    data class Pieces(
        val key: String,
        val title: String,
        val runOn: String?,
        val proposal: String?,
        /** "project, wait sentence": task numbers in it are links. */
        val waitLine: String,
        val typical: String?,
        val model: String?,
        /** Only when there is more than one account to tell apart (task 2181). */
        val account: String?,
        val issue: Long,
        val issueUrl: String,
        val canApprove: Boolean,
        val blockers: List<Long>,
    )

    fun pieces(r: TaskRow, accounts: Int, canAct: Boolean): Pieces = Pieces(
        key = r.key,
        title = r.title,
        runOn = runOnMarker(r),
        proposal = r.proposal.ifEmpty { null },
        waitLine = "${r.project}, ${QueueWait.line(r)}",
        typical = r.typical.ifEmpty { null },
        model = r.display.ifEmpty { r.model }.ifEmpty { null },
        account = ProviderServing.rowLabel(r, accounts),
        issue = r.issue,
        issueUrl = r.issue_url,
        canApprove = r.state == "proposed" && canAct && "approve" in r.allowed_actions,
        blockers = r.blockers,
    )
}

/**
 * What the card's meta line shows at a width: the pieces give way in this order (the model first, then the
 * usual time); the time in state, the account and the state icon never do. [WRAPPED] keeps only those and
 * puts the account on a second line.
 */
enum class MetaFit {
    ALL, NO_MODEL, NO_TYPICAL, WRAPPED;

    val showsModel: Boolean get() = this == ALL
    val showsTypical: Boolean get() = this == ALL || this == NO_MODEL

    companion object {
        /**
         * The first variant whose pieces fit [available] on one line; [WRAPPED] when none does. Widths are
         * ideal widths; an absent piece is null.
         */
        fun choose(
            available: Double, spacing: Double, duration: Double, typical: Double?, model: Double?,
            account: Double?, icon: Double,
        ): MetaFit {
            fun fits(vararg parts: Double?): Boolean {
                val w = parts.filterNotNull()
                return w.sum() + spacing * maxOf(0, w.size - 1) <= available
            }
            return when {
                fits(duration, typical, model, account, icon) -> ALL
                fits(duration, typical, account, icon) -> NO_MODEL
                fits(duration, account, icon) -> NO_TYPICAL
                else -> WRAPPED
            }
        }
    }
}
