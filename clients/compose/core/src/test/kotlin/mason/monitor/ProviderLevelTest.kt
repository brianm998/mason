// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import kotlin.test.Test
import kotlin.test.assertEquals
import mason.v1.ProviderStatus

/** Task 2189: the top bar's account cards, from the daemon's card level. */
class ProviderLevelTest {
    @Test
    fun everyLevelHasItsColourIconAndGlyph() {
        val want = mapOf(
            "ok" to Triple(ProviderTone.GREEN, "CheckCircle", "✓"),
            "low" to Triple(ProviderTone.YELLOW, "RemoveCircle", "−"),
            "extra" to Triple(ProviderTone.YELLOW, "AttachMoney", "$"),
            "full" to Triple(ProviderTone.RED, "Speed", "▮"),
            "waiting" to Triple(ProviderTone.RED, "Schedule", "◷"),
            "paused" to Triple(ProviderTone.RED, "PauseCircle", "⏸"),
            "down" to Triple(ProviderTone.RED, "CloudOff", "⚡"),
            "not_logged_in" to Triple(ProviderTone.RED, "Lock", "🔒"),
            "unknown" to Triple(ProviderTone.GREY, "HelpOutline", "?"),
        )
        assertEquals(want.keys, ProviderLevel.entries.map { it.word }.toSet())
        for ((word, t) in want) {
            val l = ProviderLevel.of(word)
            assertEquals(word, l.word)
            assertEquals(t, Triple(l.tone, l.material, l.glyph), word)
        }
        assertEquals("gauge.with.dots.needle.100percent", ProviderLevel.FULL.sfSymbol)
        assertEquals("icloud.slash.fill", ProviderLevel.DOWN.sfSymbol)
    }

    @Test
    fun anEmptyOrStrangeLevelIsUnknown() {
        assertEquals(ProviderLevel.UNKNOWN, ProviderLevel.of(""))
        assertEquals(ProviderLevel.UNKNOWN, ProviderLevel.of("melting"))
    }

    @Test
    fun aCardShowsTheLabelAndTheDaemonsSentence() {
        val c = TopBarProvider.of(ProviderStatus(name = "claude", label = "Claude Max", level = "low", level_text = "Running low: 5-hour 82%, resets 1 h 10 m."))
        assertEquals("Claude Max", c.label)
        assertEquals(ProviderLevel.LOW, c.level)
        assertEquals("Claude Max: Running low: 5-hour 82%, resets 1 h 10 m.", c.description)
        assertEquals("topbar-provider:claude", c.tag)
    }

    @Test
    fun anOlderDaemonsAccountStillGetsACard() {
        val c = TopBarProvider.of(ProviderStatus(name = "codex"))
        assertEquals("codex", c.label)
        assertEquals(ProviderLevel.UNKNOWN, c.level)
        assertEquals("Status unknown: no report from this account yet.", c.text)
    }

    @Test
    fun cardsFollowThePriorityOrderThenTheDaemonsOrder() {
        val ps = listOf(
            ProviderStatus(name = "a"),
            ProviderStatus(name = "b", has_priority = true, priority = 2),
            ProviderStatus(name = "c"),
            ProviderStatus(name = "d", has_priority = true, priority = 1),
        )
        assertEquals(listOf("d", "b", "a", "c"), TopBarProvider.cards(ps).map { it.name })
        assertEquals(emptyList(), TopBarProvider.cards(emptyList()))
    }
}
