// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.TaskBadge

/**
 * How a task health badge (#2206) is drawn, apart from any view: which icon, which colour class and
 * what is spoken. Null from [of] when the daemon sent no badge. The same choices as the Swift client.
 */
data class TaskBadgeStyle(
    val icon: Icon,
    val level: Level,
    /** The number of problems when there is more than one (shown instead of the icon). */
    val count: Int?,
    val text: String,
    val detail: String,
) {
    enum class Level { WARN, ACT, INFO }

    /** The glyph drawn in the circle; the app draws each with paths or a text mark. */
    enum class Icon { ZZZ, HOURGLASS, CLOCK, REPEAT, QUESTION, PAUSE, EXCLAMATION }

    /** Appended to a card's or row's accessibility label. */
    val spoken: String get() = if (detail.isEmpty()) text else "$text. $detail"

    /** The hover panel's lead lines: text, then detail when there is some. */
    val hoverLines: List<String> get() = if (detail.isEmpty()) listOf(text) else listOf(text, detail)

    companion object {
        /** Diameter at card scale 1, in dp; the circle sits half outside the card's corner. */
        const val DIAMETER = 12

        fun of(b: TaskBadge?): TaskBadgeStyle? {
            if (b == null || b.kind.isEmpty()) return null
            return TaskBadgeStyle(icon(b.kind), level(b.level), if (b.also.isEmpty()) null else b.also.size + 1, b.text, b.detail)
        }

        fun icon(kind: String): Icon = when (kind) {
            "quiet" -> Icon.ZZZ
            "waiting_long" -> Icon.HOURGLASS
            "slow" -> Icon.CLOCK
            "circling" -> Icon.REPEAT
            "needs_you" -> Icon.QUESTION
            "held" -> Icon.PAUSE
            else -> Icon.EXCLAMATION
        }

        /** Unknown levels are gray, so a held task is never drawn as a warning. */
        fun level(s: String): Level = when (s) {
            "warn" -> Level.WARN
            "act" -> Level.ACT
            else -> Level.INFO
        }
    }
}
