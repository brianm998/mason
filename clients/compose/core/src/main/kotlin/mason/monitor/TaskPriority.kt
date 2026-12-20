// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

/**
 * A task's priority as the monitors show it (`TaskRow.priority`: urgent, high, normal, low; "" from an
 * older daemon). Pure: the views pick the colours from the theme tokens (urgent attention, high warm, low muted).
 */
object TaskPriority {
    /** The levels in the order the menu offers them. */
    val LEVELS: List<String> = listOf("urgent", "high", "normal", "low")

    /** "Urgent", "High", "Normal", "Low"; "" for anything else (including an older daemon's empty level). */
    fun label(priority: String): String = if (priority in LEVELS) priority.replaceFirstChar { it.uppercase() } else ""

    /** What a screen reader says: "priority high"; "" when the level is unknown. */
    fun spoken(priority: String): String = if (priority in LEVELS) "priority $priority" else ""

    /**
     * The word a card's key line shows at [size]: Normal stays quiet at XS and S, XS has no room for a
     * word (it gets [mark]), from M every level shows. "" when nothing shows.
     */
    fun cardWord(priority: String, size: TaskCardSize): String {
        if (priority !in LEVELS || size == TaskCardSize.XS) return ""
        if (priority == "normal" && size < TaskCardSize.M) return ""
        return label(priority)
    }

    /** The one-character mark of the XS card; "" for Normal and an unknown level. */
    fun mark(priority: String, size: TaskCardSize): String =
        if (size == TaskCardSize.XS && priority in LEVELS && priority != "normal") "●" else ""

    /** What the task page's Priority row is. */
    enum class Row { NONE, TEXT, MENU }

    /** No row without a level; a menu while the daemon accepts a change and the viewer is the owner; else text. */
    fun row(priority: String, canSetPriority: Boolean, isOwner: Boolean): Row = when {
        priority !in LEVELS -> Row.NONE
        canSetPriority && isOwner -> Row.MENU
        else -> Row.TEXT
    }
}
