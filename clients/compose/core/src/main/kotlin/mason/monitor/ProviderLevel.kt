// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.ProviderStatus

/** The colour of a top-bar account card: green can take work, yellow can but mind it, red cannot. */
enum class ProviderTone { GREEN, YELLOW, RED, GREY }

/**
 * The daemon's card level (`ProviderStatus.level`, task 2186) as plain values: its colour, the
 * Material icon name, the SF Symbol the Swift monitor uses for it, and the text glyph Compose draws.
 */
enum class ProviderLevel(
    val word: String,
    val tone: ProviderTone,
    val material: String,
    val sfSymbol: String,
    val glyph: String,
    /** What the hover says when the daemon sent no sentence (an older daemon). */
    val fallback: String,
) {
    OK("ok", ProviderTone.GREEN, "CheckCircle", "checkmark.circle.fill", "✓", "Can take work."),
    LOW("low", ProviderTone.YELLOW, "RemoveCircle", "minus.circle.fill", "−", "Running low."),
    EXTRA("extra", ProviderTone.YELLOW, "AttachMoney", "dollarsign.circle.fill", "$", "Can take work, but bills extra now."),
    FULL("full", ProviderTone.RED, "Speed", "gauge.with.dots.needle.100percent", "▮", "Full: every session is in use."),
    WAITING("waiting", ProviderTone.RED, "Schedule", "clock.fill", "◷", "Waiting for a limit to reset."),
    PAUSED("paused", ProviderTone.RED, "PauseCircle", "pause.circle.fill", "⏸", "Paused by you. Resume it on the LLM Providers page."),
    DOWN("down", ProviderTone.RED, "CloudOff", "icloud.slash.fill", "⚡", "Down: provider not answering."),
    NOT_LOGGED_IN("not_logged_in", ProviderTone.RED, "Lock", "lock.fill", "🔒", "Not logged in."),
    UNKNOWN("unknown", ProviderTone.GREY, "HelpOutline", "questionmark.circle", "?", "Status unknown: no report from this account yet.");

    companion object {
        /** The level for a daemon word; an empty or unknown word (an older daemon) is [UNKNOWN]. */
        fun of(word: String): ProviderLevel = entries.firstOrNull { it.word == word } ?: UNKNOWN
    }
}

/** One account's card in the top bar: [label] and the symbol for [level], [text] on hover. */
data class TopBarProvider(val name: String, val label: String, val level: ProviderLevel, val text: String) {
    /** What a screen reader says: "<label>: <level_text>". */
    val description: String get() = "$label: $text"
    val tag: String get() = "topbar-provider:$name"

    companion object {
        fun of(p: ProviderStatus): TopBarProvider {
            val level = ProviderLevel.of(p.level)
            return TopBarProvider(
                name = p.name,
                label = p.label.ifEmpty { p.name },
                level = level,
                text = p.level_text.ifEmpty { level.fallback },
            )
        }

        /** One card per account in the owner's priority order; accounts with no priority last, in the daemon's order. */
        fun cards(ps: List<ProviderStatus>): List<TopBarProvider> =
            ps.withIndex()
                .sortedWith(compareBy<IndexedValue<ProviderStatus>> { !it.value.has_priority }
                    .thenBy { if (it.value.has_priority) it.value.priority else 0L }.thenBy { it.index })
                .map { of(it.value) }
    }
}
