// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.GraphNode
import mason.v1.LandedCard
import mason.v1.TaskBadge
import mason.v1.TaskRow
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min

/**
 * Task #2217 (mirror of the Swift `TaskCard.swift`, #2216): the six sizes of the shared task card, XS to
 * XXL. A size is a box in dp at text zoom 1, sized for the theme's body text (task #2835); the box and every
 * line metric grow with the text zoom and the text uses the theme's styles, so a size only picks how much
 * shows. Each size shows everything the one before it shows ([TaskCardLayout.fit] decides which lines fit).
 */
enum class TaskCardSize(val width: Double, val height: Double) {
    XS(88.0, 36.0), S(128.0, 56.0), M(192.0, 92.0), L(256.0, 128.0), XL(320.0, 180.0), XXL(384.0, 254.0);

    /** The box's width at a text zoom: the zoom-1 width times the zoom. */
    fun width(zoom: Double): Double = width * TaskCardLayout.clampZoom(zoom)

    /** The box's height at a text zoom: the zoom-1 height times the zoom. */
    fun height(zoom: Double): Double = height * TaskCardLayout.clampZoom(zoom)

    /** How many text lines the box holds under the key line, with no count line above the bar. */
    val lineBudget: Int
        get() = max(0, ((height - TaskCardLayout.TOP_PAD - TaskCardLayout.barBlock(false) - TaskCardLayout.KEY_LINE) / TaskCardLayout.TEXT_LINE).toInt())

    /** The most title lines this size gives the title: none at XS, one at S, two from M. */
    val titleLineLimit: Int get() = when (this) { XS -> 0; S -> 1; else -> 2 }

    /** The scale of the old geometry that has this size's width. */
    val legacyScale: Double get() = width / 96.0

    /** The next size up (`+1`) or down (`-1`); the same size at an end. */
    fun stepped(by: Int): TaskCardSize = entries[min(max(ordinal + by, 0), entries.size - 1)]

    companion object {
        /** From the name kept in the preferences. */
        fun named(name: String?): TaskCardSize? = entries.firstOrNull { it.name == name }

        private val LEGACY = listOf(0.75 to XS, 1.0 to S, 1.25 to M, 1.5 to M, 2.0 to L, 2.5 to XL, 3.0 to XXL)

        /** The size the task graph's old scale preference maps to: 0.75 XS, 1 S, 1.25 and 1.5 M, 2 L, 2.5 XL, 3 XXL; else the nearest. */
        fun fromLegacyScale(s: Double): TaskCardSize =
            if (!s.isFinite()) S else LEGACY.minByOrNull { abs(it.first - s) }?.second ?: S
    }
}

/** The four task priorities, most urgent first (the words of `TaskRow.priority`). */
object TaskPriority {
    val levels = listOf("urgent", "high", "normal", "low")

    /** "Urgent", "High", "Normal", "Low"; "" for anything else. */
    fun word(level: String): String = if (level in levels) level.replaceFirstChar { it.uppercase() } else ""
}

/** One link on a card: a task and its state ("" when not known). */
data class TaskCardLink(val id: Long, val state: String = "") {
    /** "#12" or "#12 (landed)". */
    val text: String get() = if (state.isEmpty()) "#$id" else "#$id ($state)"
}

/**
 * What a card can say about a task, every field optional, built from a sidebar row, a graph node or a
 * landed card. Pure: the view adds the live things (clock, bar, count).
 */
data class TaskCardContent(
    val id: Long = 0,
    val key: String = "",
    val project: String = "",
    val title: String = "",
    val state: String = "",
    /** `running`, `waiting`, `problem` or `done`: the card's colour. */
    val status: String = "done",
    /** The wait sentence, the step or the failure (`QueueWait.line`). */
    val activity: String = "",
    val step: String = "",
    val check: String = "",
    val doing: String = "",
    val model: String = "",
    val stateSinceMs: Long = 0,
    val inStateMs: Long = 0,
    val typical: String = "",
    val runOn: String = "",
    val account: String = "",
    val blockers: List<TaskCardLink> = emptyList(),
    val blocks: List<TaskCardLink> = emptyList(),
    val issue: Long = 0,
    val issueUrl: String = "",
    val canApprove: Boolean = false,
    val summary: String = "",
    val proposal: String = "",
    val testImmune: Boolean = false,
    val diagnosis: String = "",
    val badge: TaskBadge? = null,
    /** The running cell's count (set by the view from the live bar); shown above the bar from M. */
    val countText: String = "",
    /** The GitHub chips of a task waiting on GitHub (`active_github`); empty from an older daemon. */
    val github: List<GithubLink> = emptyList(),
    /** What the task waits on (`TaskRow.waiting_on`): `landing`, `resource`, `other` or "". */
    val waitingOn: String = "",
    /** `TaskRow.priority`: "urgent", "high", "normal", "low"; "" from an older daemon or a card with no row. */
    val priority: String = "",
) {
    /** The level's word ("Urgent", "High", "Normal", "Low"), "" when unknown. */
    val priorityWord: String get() = TaskPriority.word(priority)

    /** The word the key line shows at [size]: Normal stays quiet at XS and S; "" for none. XS draws a mark instead of the word. */
    fun priorityShown(size: TaskCardSize): String =
        if (priorityWord.isEmpty() || (priority == "normal" && size < TaskCardSize.M)) "" else priorityWord

    /** The spoken part of the card's label, "priority high"; "" when unknown. */
    val priorityPhrase: String get() = if (priorityWord.isEmpty()) "" else "priority $priority"

    /** Whether the card is drawn faded (#3057). */
    val isWaiting: Boolean get() = waitingOn.isNotEmpty()

    /** "waiting: for another task to land", "waiting: for a resource", "waiting" or "". */
    val waitingPhrase: String get() = CardFade.phrase(waitingOn)

    /** "12 min, usually 15 to 20 min" at daemon time [now]; null when nothing is known. */
    fun timeText(now: Long): String? {
        if (stateSinceMs == 0L && inStateMs == 0L && typical.isEmpty()) return null
        val ms = if (stateSinceMs == 0L) inStateMs else max(0L, now - stateSinceMs)
        val d = Format.duration(ms)
        return if (typical.isEmpty()) d else "$d, $typical"
    }

    /** The test-immune and diagnosis marks as one line, null when neither applies. */
    val marks: String?
        get() {
            val m = mutableListOf<String>()
            if (testImmune) m += "immune to testing"
            when (diagnosis) {
                "ready" -> m += "diagnosis ready"
                "running" -> m += "diagnosing"
            }
            return if (m.isEmpty()) null else m.joinToString(" · ")
        }

    companion object {
        /** The status colour a sidebar row's state stands for. */
        fun statusForState(s: String): String = when (s) {
            "developing", "testing", "reviewing", "landing", "running", "verifying" -> "running"
            "failed", "stuck", "held" -> "problem"
            "landed", "canceled", "done" -> "done"
            else -> "waiting"
        }

        /** From a sidebar row. [canAct] lets the Approve line show for a proposed task. */
        fun of(r: TaskRow, canAct: Boolean = false, showAccount: Boolean = true) = TaskCardContent(
            id = r.id, key = r.key, project = r.project, title = r.title, state = r.state,
            status = statusForState(r.state),
            activity = QueueWait.line(r),
            step = r.step, check = r.check, doing = r.doing,
            model = r.display.ifEmpty { r.model },
            stateSinceMs = r.state_since_ms, inStateMs = r.in_state_ms, typical = r.typical,
            runOn = runOnMarker(r) ?: "",
            account = if (showAccount) r.account else "",
            blockers = if (r.blocker_links.isEmpty()) r.blockers.map { TaskCardLink(it) }
                else r.blocker_links.map { TaskCardLink(it.task, it.state) },
            blocks = r.blocks.map { TaskCardLink(it) },
            issue = r.issue, issueUrl = r.issue_url,
            canApprove = canAct && r.state == "proposed" && "approve" in r.allowed_actions,
            proposal = r.proposal, testImmune = r.test_immune, diagnosis = r.diagnosis,
            badge = r.badge,
            github = GithubLinks.chips(r),
            waitingOn = r.waiting_on,
            priority = r.priority,
        )

        /** From a graph node: its `row` when the daemon sent one, else its own fields. */
        fun of(n: GraphNode, canAct: Boolean = false, showAccount: Boolean = true): TaskCardContent {
            val row = n.row
            var c = if (row != null) of(row, canAct, showAccount) else TaskCardContent()
            c = if (row != null) {
                c.copy(
                    status = n.status.ifEmpty { c.status },
                    id = if (c.id == 0L) n.id else c.id,
                    key = c.key.ifEmpty { n.key },
                    title = c.title.ifEmpty { n.title },
                    project = c.project.ifEmpty { n.project },
                    state = c.state.ifEmpty { n.state },
                    activity = c.activity.ifEmpty { n.status_text },
                    step = c.step.ifEmpty { n.step },
                )
            } else {
                c.copy(
                    id = n.id, key = n.key, project = n.project, title = n.title, state = n.state,
                    status = n.status.ifEmpty { statusForState(n.state) },
                    activity = n.status_text, step = n.step,
                    blockers = n.needs.map { TaskCardLink(it.id, it.state) },
                )
            }
            return c.copy(summary = n.summary, badge = c.badge ?: n.badge)
        }

        /** From a card of the Landed page. */
        fun of(c: LandedCard) = TaskCardContent(
            id = c.id, key = c.key, title = c.title, state = "landed", status = "done",
            activity = if (c.batch > 0) "landed in batch #${c.batch}" else "landed",
        )
    }
}

/** Which lines a card shows, from its content, its size and its width. */
object TaskCardLayout {
    // Task #2835: the metrics at text zoom 1, for the theme's body (14) and small (12) text: a body line is
    // about 17 dp tall. Every one grows with the text zoom (the `zoom` parameters).
    const val TOP_PAD = 6.0
    const val KEY_LINE = 20.0
    const val TEXT_LINE = 18.0
    const val APPROVE_LINE = 26.0
    const val COUNT_LINE = 16.0
    const val BAR_HEIGHT = 4.0
    const val BOTTOM_PAD = 6.0
    const val LEFT_PAD = 8.0
    /** Room kept at the right for the health badge. */
    const val RIGHT_PAD = 16.0
    /** About 7.3 dp a character at the body font. */
    const val CHAR_WIDTH = 7.3

    /** The zoom a card honours: the theme's text zoom, kept finite and at least 0.5. */
    fun clampZoom(z: Double): Double = if (z.isFinite()) max(z, 0.5) else 1.0

    fun barBlock(hasCount: Boolean): Double = (if (hasCount) COUNT_LINE else 0.0) + BAR_HEIGHT + BOTTOM_PAD

    /** A line of a card, other than the key line and the bar that always stay. Declared in display order. */
    enum class Line(val from: TaskCardSize) {
        TITLE(TaskCardSize.S), ACTIVITY(TaskCardSize.M),
        TIME(TaskCardSize.L), MODEL(TaskCardSize.L), STEP(TaskCardSize.L),
        CHECK(TaskCardSize.XL), DOING(TaskCardSize.XL), RUN_ON(TaskCardSize.XL), ACCOUNT(TaskCardSize.XL),
        BLOCKERS(TaskCardSize.XL), ISSUE(TaskCardSize.XL), APPROVE(TaskCardSize.XL),
        SUMMARY(TaskCardSize.XXL), BLOCKS(TaskCardSize.XXL), PROPOSAL(TaskCardSize.XXL), MARKS(TaskCardSize.XXL),
    }

    /**
     * The order lines give way in, first to go first: the summary, blocks, proposal, then the rest of what
     * XXL and XL add, then run-on and account before model, time and activity; the title's lines go last
     * (down to none), and the key line and bar never.
     */
    val dropOrder: List<Line> = listOf(
        Line.SUMMARY, Line.BLOCKS, Line.PROPOSAL, Line.MARKS, Line.ISSUE, Line.BLOCKERS, Line.ACCOUNT, Line.RUN_ON,
        Line.DOING, Line.CHECK, Line.STEP, Line.MODEL, Line.TIME, Line.ACTIVITY, Line.APPROVE, Line.TITLE,
    )

    /** The outcome: the lines shown in display order, the title's and summary's line counts, whether the count shows, and the height a fluid card needs. */
    data class Fit(val lines: List<Line>, val titleLines: Int, val summaryLines: Int, val showCount: Boolean, val height: Double) {
        fun shows(l: Line) = l in lines
    }

    private fun present(l: Line, c: TaskCardContent): Boolean = when (l) {
        Line.TITLE -> c.title.isNotEmpty()
        Line.ACTIVITY -> c.activity.isNotEmpty()
        Line.TIME -> c.stateSinceMs != 0L || c.inStateMs != 0L || c.typical.isNotEmpty()
        Line.MODEL -> c.model.isNotEmpty()
        Line.STEP -> c.step.isNotEmpty() && c.step != c.activity
        Line.CHECK -> c.check.isNotEmpty()
        Line.DOING -> c.doing.isNotEmpty()
        Line.RUN_ON -> c.runOn.isNotEmpty()
        Line.ACCOUNT -> c.account.isNotEmpty()
        Line.BLOCKERS -> c.blockers.isNotEmpty()
        Line.ISSUE -> c.issue != 0L
        Line.APPROVE -> c.canApprove
        Line.SUMMARY -> c.summary.isNotEmpty()
        Line.BLOCKS -> c.blocks.isNotEmpty()
        Line.PROPOSAL -> c.proposal.isNotEmpty()
        Line.MARKS -> c.marks != null
    }

    /** Lines a text needs at [width] (estimated by character count). */
    fun wrapLines(text: String, width: Double, zoom: Double = 1.0): Int {
        val perLine = max(1, ((width / clampZoom(zoom) - LEFT_PAD - RIGHT_PAD) / CHAR_WIDTH).toInt())
        return max(1, (text.length + perLine - 1) / perLine)
    }

    /** [width] and the returned height are in dp at the text zoom [zoom]; the line choice is the same at every zoom. */
    fun fit(content: TaskCardContent, size: TaskCardSize, width: Double? = null, zoom: Double = 1.0): Fit {
        val c = content
        val z = clampZoom(zoom)
        val w = (width ?: (size.width * z)) / z
        val showCount = size >= TaskCardSize.M && c.countText.isNotEmpty()
        val room = size.height - TOP_PAD - KEY_LINE - barBlock(showCount)
        val shown = Line.entries.filter { it != Line.SUMMARY && it.from <= size && present(it, c) }.toMutableList()
        var titleLines = if (Line.TITLE in shown) min(size.titleLineLimit, wrapLines(c.title, w)) else 0
        if (titleLines == 0) shown.remove(Line.TITLE)
        fun used(): Double = shown.sumOf { l ->
            when (l) {
                Line.TITLE -> TEXT_LINE * titleLines
                Line.APPROVE -> APPROVE_LINE
                else -> TEXT_LINE
            }
        }
        for (l in dropOrder) {
            if (used() <= room) break
            if (l !in shown) continue
            if (l == Line.TITLE) {
                while (titleLines > 0 && used() > room) titleLines--
                if (titleLines == 0) shown.remove(Line.TITLE)
            } else shown.remove(l)
        }
        val base = used()
        var summaryLines = 0
        if (size >= TaskCardSize.XXL && c.summary.isNotEmpty()) {
            summaryLines = min(wrapLines(c.summary, w), max(0, ((room - base) / TEXT_LINE).toInt()))
            if (summaryLines > 0) shown += Line.SUMMARY
        }
        shown.sortBy { it.ordinal }
        val text = base + TEXT_LINE * summaryLines
        return Fit(shown, titleLines, summaryLines, showCount, (TOP_PAD + KEY_LINE + text + barBlock(showCount)) * z)
    }
}
