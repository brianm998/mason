// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.Answer
import mason.v1.CardOption
import mason.v1.DecisionCard
import mason.v1.OwnerStep

// The Instructions dialog's logic (s1685), with no window: which options open it, the state of
// each step, when "Done" is enabled, what carries over when the agent revises the steps, and the
// JSON the answer sends. The names and rules are those of the Swift MonitorCore (Instructions.swift).

/** What the owner did with one step. */
enum class StepStatus(val wire: String) { PENDING("pending"), DONE("done"), SKIPPED("skipped"), CHANGED("changed") }

data class OwnerStepProgress(
    val status: StepStatus = StepStatus.PENDING,
    /** The owner's note; meant for "changed", kept for any status. */
    val note: String = "",
)

object OwnerStepsRules {
    /** The owner does the work of this option: `who` is "owner" or "both". An empty `who` (an older daemon) is not owner work. */
    fun ownerActs(o: CardOption): Boolean = o.who == "owner" || o.who == "both"

    /** An option the owner acts on, or with steps, opens the dialog instead of answering. */
    fun opensDialog(o: CardOption): Boolean = ownerActs(o) || o.steps.isNotEmpty()

    /** The badge in front of an owner option's number; null for an option MASON carries out. */
    fun youDoThisBadge(o: CardOption): String? = if (ownerActs(o)) "YOU DO THIS" else null

    /** The line above the options of a card with at least one owner option; null otherwise. */
    fun cardPreface(card: DecisionCard): String? =
        if (card.options.any(::ownerActs))
            "Options marked YOU DO THIS are work you do yourself. Picking one opens instructions and a chat for help; MASON waits until you press Done."
        else null

    /** The quieter line under a "both" option; null unless `who` is "both" and the card gave an action. */
    fun continuesLine(o: CardOption, action: String?): String? {
        val a = action?.trim().orEmpty()
        return if (o.who == "both" && a.isNotEmpty()) "then MASON continues: $a" else null
    }

    /** "waiting on you: <label>" for the sidebar row and the Needs-you list. */
    fun waitingLine(label: String): String = "waiting on you: $label"

    /** The machines an option's steps are on, in order, each once. */
    fun hosts(o: CardOption): List<String> = o.steps.map { it.host }.distinct()

    /** How a host is named: "any" is any machine. */
    fun hostName(host: String): String = when (host) {
        "any", "" -> "any machine"
        "coordinator" -> "the coordinator"
        else -> host
    }

    /** "needs you on marmot", "needs you on marmot and the coordinator"; null for an option without steps. */
    fun marker(o: CardOption): String? {
        val h = hosts(o).map(::hostName)
        if (h.isEmpty()) return null
        val list = if (h.size == 1) h[0] else h.dropLast(1).joinToString(", ") + " and " + h.last()
        return "needs you on $list"
    }

    /** "Open instructions: 3 steps on marmot and the coordinator ›"; null for an option without steps. */
    fun hint(o: CardOption): String? {
        if (o.steps.isEmpty()) return null
        val h = hosts(o).map(::hostName)
        val list = if (h.size == 1) h[0] else h.dropLast(1).joinToString(", ") + " and " + h.last()
        val n = o.steps.size
        return "Open instructions: $n step${if (n == 1) "" else "s"} on $list ›"
    }

    /** A step with no command: work the owner does by hand, shown as text with nothing to copy. */
    fun byHand(s: OwnerStep): Boolean = s.run.isBlank()

    /** With a step by hand, the chat about it is the dialog's prominent action. */
    fun chatIsProminent(steps: List<OwnerStep>): Boolean = steps.any(::byHand)

    /** The button on a step by hand. */
    const val CHAT_ABOUT_STEP = "Chat with an agent about this step"

    /** The first message of the chat that button opens. */
    fun chatMessage(index: Int, s: OwnerStep): String = "Help me with step ${index + 1}: ${s.why}"

    /** The first step's command (or, by hand, what to do) on one line, cut to [max] characters with an ellipsis; null without steps. */
    fun preview(o: CardOption, max: Int = 60): String? {
        val s = o.steps.firstOrNull() ?: return null
        val line = (if (byHand(s)) s.why else s.run).lines().joinToString(" ") { it.trim() }
        return if (line.length <= max) line else line.take(max - 1) + "…"
    }

    /** What the row says to assistive tech and in its tooltip. */
    fun accessibility(o: CardOption): String =
        if (opensDialog(o)) "${o.label}. Opens the instructions; does not send an answer." else o.label

    /** The command with its directory in front, as one line to paste: `cd <dir> && <run>`. */
    fun oneLine(s: OwnerStep): String =
        if (byHand(s)) s.why else if (s.dir.isEmpty()) s.run else "cd ${OpenSession.quote(s.dir)} && ${s.run}"
}

/**
 * One open Instructions dialog: the option, its steps at a version, the owner's state per step,
 * and the previous version after a revision.
 */
data class InstructionsState(
    val task: Long,
    val option: Int,
    val cardHash: String,
    val question: String,
    val label: String,
    val version: Int,
    val steps: List<OwnerStep>,
    val progress: List<OwnerStepProgress>,
    /** The version before the latest revision, for "see the previous version". */
    val previous: Previous? = null,
    /** The steps session, once the owner first wrote. */
    val session: Long? = null,
    /** The answer box's text: kept with the ticks on Close, sent as the answer's context. */
    val draft: String = "",
) {
    data class Previous(val version: Int, val steps: List<OwnerStep>)

    /** The key the ticks are kept under while the monitor runs. */
    val key: String get() = key(task, cardHash, option)

    val revised: Boolean get() = previous != null

    /** Every step is ticked, skipped or changed. */
    val allSettled: Boolean get() = progress.isNotEmpty() && progress.all { it.status != StepStatus.PENDING }

    /** "Send" is enabled when every step is settled or the answer box has text. */
    val canSend: Boolean get() = allSettled || draft.isNotBlank() || progress.isEmpty()

    /** The answer carries `steps_run` only when there were steps to run. */
    val sendsSteps: Boolean get() = steps.isNotEmpty()

    val remaining: Int get() = progress.count { it.status == StepStatus.PENDING }

    /** Tick a step; ticking the state it already has clears it. */
    fun set(i: Int, status: StepStatus): InstructionsState {
        if (i !in progress.indices) return this
        val now = if (progress[i].status == status) StepStatus.PENDING else status
        return copy(progress = progress.toMutableList().also { it[i] = it[i].copy(status = now) })
    }

    fun setNote(i: Int, note: String): InstructionsState {
        if (i !in progress.indices) return this
        return copy(progress = progress.toMutableList().also { it[i] = it[i].copy(note = note) })
    }

    /**
     * The card now carries another version of the steps: a newer one replaces the list (ticks
     * stay for steps whose command did not change), an equal or older one is ignored (the same
     * state comes back).
     */
    fun update(version: Int, steps: List<OwnerStep>): InstructionsState {
        if (version <= this.version || steps.isEmpty()) return this
        val free = this.steps.indices.toMutableList()
        val next = steps.map { s ->
            val at = free.indexOfFirst { this.steps[it].run == s.run && this.steps[it].host == s.host && this.steps[it].dir == s.dir &&
                    (!OwnerStepsRules.byHand(s) || this.steps[it].why == s.why)
            }
            if (at >= 0) progress[free.removeAt(at)] else OwnerStepProgress()
        }
        return copy(version = version, steps = steps, progress = next, previous = Previous(this.version, this.steps))
    }

    /** Read the card as it stands now; this state when the option is gone or has the same version. */
    fun follow(card: DecisionCard): InstructionsState {
        val o = card.options.getOrNull(option) ?: return this
        return update(o.steps_version, o.steps)
    }

    /**
     * `steps_run` as the daemon reads it: the version followed, the steps session when there was
     * one, and each step's state and note.
     */
    fun stepsRunJson(): String {
        val steps = progress.map { p ->
            val s = sortedMapOf<String, Any?>("status" to p.status.wire)
            val n = p.note.trim()
            if (n.isNotEmpty()) s["note"] = n
            s
        }
        val o = sortedMapOf<String, Any?>("version" to version, "steps" to steps)
        session?.let { o["session"] = it }
        return Codec.body(o)
    }

    /**
     * The answer for "Send", or for "Answer without doing them" (`withSteps` false:
     * the plain option answer). The daemon takes the actor from the connection, so the typed
     * `Answer` is sent and not a raw POST.
     */
    fun answer(context: String = "", withSteps: Boolean = true): Answer =
        Answer(
            task = task, answer = (option + 1).toString(), card_hash = cardHash,
            context = contextText(context) ?: "", steps_run = if (withSteps) stepsRunJson() else "",
        )

    companion object {
        fun key(task: Long, hash: String, option: Int) = "$task:$hash:$option"

        /** The state for an option, or null when it has no steps (or is no option). */
        fun open(task: Long, card: DecisionCard, option: Int): InstructionsState? {
            val o = card.options.getOrNull(option) ?: return null
            if (!OwnerStepsRules.opensDialog(o)) return null
            return InstructionsState(
                task = task, option = option, cardHash = card.hash, question = card.ask, label = o.label,
                version = o.steps_version, steps = o.steps, progress = List(o.steps.size) { OwnerStepProgress() },
            )
        }
    }
}
