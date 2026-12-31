// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import java.time.ZoneId
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue
import mason.v1.ProviderStatus
import mason.v1.SpendView
import mason.v1.TokenLine
import mason.v1.UsageTokens
import mason.v1.UsageWindow

/** The LLM Providers cards: order labels, drag status, usage lines, policy words, row layout. */
class ProviderUsageTest {
    @Test fun orderLabels() {
        assertEquals("Preferred provider", ProviderOrder.label(0))
        assertEquals(listOf("2nd", "3rd", "4th", "11th", "12th", "13th", "21st"), listOf(1, 2, 3, 10, 11, 12, 20).map { ProviderOrder.label(it) })
    }

    @Test fun dragLabels() {
        assertEquals("Top priority", ProviderOrder.dragLabel(2, 0))
        assertEquals("Increase priority", ProviderOrder.dragLabel(3, 1))
        assertEquals("Reduce priority", ProviderOrder.dragLabel(0, 2))
        assertNull(ProviderOrder.dragLabel(1, 1))
    }

    @Test fun windowLine() {
        val w = UsageWindow(id = "5h", label = "5-hour", reported = true, has_percent = true, percent = 82.0, has_reset = true,
            resets_text = "resets in 1 h", runs_out_text = "limit in ~2 h")
        val l = ProviderUsage.window(w)
        assertEquals("82% used", l.used); assertEquals("18% left", l.left)
        assertEquals("limit in ~2 h", l.runsOut)
        assertEquals(0.82f, l.fraction!!, 0.001f)
        assertNull(ProviderUsage.window(UsageWindow(id = "w", label = "Weekly")).fraction)
    }

    @Test fun resetTextUsesTheDeviceZone() {
        val la = ZoneId.of("America/Los_Angeles")
        val now = java.time.Instant.ofEpochSecond(1_796_299_200) // 2026-12-03 12:00 UTC = 04:00 LA
        val w = UsageWindow(id = "5h", label = "5-hour", has_reset = true, resets_at = 1_796_299_200 + 2 * 3600 + 14 * 60, resets_text = "resets in 2 h 14 m, at 14:14 UTC")
        assertEquals("resets in 2 h 14 m, at 06:14", ProviderUsage.resetText(w, now, la))
        assertEquals("resets in 2 h 14 m, at 14:14", ProviderUsage.resetText(w, now, ZoneId.of("UTC")))
        val later = w.copy(resets_at = 1_796_299_200 + 29 * 3600)
        assertEquals("resets in 1 d 5 h, at Fri 09:00", ProviderUsage.resetText(later, now, la))
        assertEquals("resets in 2 h", ProviderUsage.resetText(w.copy(resets_at = 0, resets_text = "resets in 2 h"), now, la))
        assertEquals("", ProviderUsage.resetText(w.copy(has_reset = false), now, la))
    }

    @Test fun windowZoneTones() {
        fun tone(z: String) = ProviderUsage.window(UsageWindow(id = "w", label = "w", reported = true, zone = z)).tone
        assertEquals(ProviderTone.GREEN, tone("ok"))
        assertEquals(ProviderTone.YELLOW, tone("low"))
        assertEquals(ProviderTone.RED, tone("blocked"))
        assertEquals(ProviderTone.GREY, tone("sideways"))
    }

    @Test fun tokensAndMoney() {
        val t = UsageTokens(by_model = listOf(TokenLine(has_input = true, input = 1_000_000, has_output = true, output = 200_000)))
        val p = ProviderStatus(
            name = "a", tokens_window = t, has_snapshot = true, age = "just now", costs_extra_now = true,
            spend = SpendView(has_credit_left = true, credit_left_usd = 12.5, cycle_resets_at = 1_798_761_600),
        )
        assertEquals("tokens: 1.2M this window", ProviderUsage.tokensLine(p))
        assertEquals("\$12.50 credit left this cycle, cycle resets Jan 1", ProviderUsage.moneyLine(p, ZoneId.of("UTC")))
        assertEquals("costing extra", ProviderUsage.extraLine(p))
        assertEquals("just now", ProviderUsage.ageLine(p))
        assertEquals("nothing reported yet", ProviderUsage.ageLine(ProviderStatus(name = "b")))
        assertEquals("a", ProviderUsage.heading(p))
        assertEquals("Main", ProviderUsage.heading(p.copy(label = "Main")))
    }

    @Test fun aLocalAccountHasOnlyItsWeeksTokens() {
        val week = UsageTokens(by_model = listOf(TokenLine(has_input = true, input = 7_000_000, has_output = true, output = 1_000_000)))
        val p = ProviderStatus(name = "q", location = "local", tokens_week = week)
        assertTrue(ProviderCard.of(p).local)
        assertEquals("", ProviderUsage.ageLine(p))
        assertEquals("tokens this week: 8.0M", ProviderUsage.weekLine(p))
        assertEquals("", ProviderUsage.weekLine(p.copy(tokens_week = null)))
        // A subscription account is unchanged.
        val s = p.copy(location = "remote")
        assertFalse(ProviderCard.of(s).local)
        assertEquals("nothing reported yet", ProviderUsage.ageLine(s))
        assertEquals("tokens: 8.0M this week", ProviderUsage.tokensLine(s))
    }

    @Test fun policyWords() {
        assertEquals("Policy: Fiscal restraint", ProviderPolicy.header("fiscal-restraint"))
        assertEquals("Policy: Fiscal restraint", ProviderPolicy.header("spending"))
        assertEquals("Switch to fiscal restraint", ProviderPolicy.switchLabel("speed"))
        assertEquals("Switch to speed", ProviderPolicy.switchLabel("fiscal-restraint"))
        assertTrue(ProviderPolicy.help("speed").contains("every account"))
        assertTrue(ProviderPolicy.switchHelp("speed").contains("never starts"))
    }

    @Test fun levels() {
        assertEquals(LevelTone.OK, ProviderLevels.tone("ok"))
        assertEquals(LevelTone.WARN, ProviderLevels.tone("extra"))
        assertEquals(LevelTone.BAD, ProviderLevels.tone("down"))
        assertEquals(LevelTone.MUTED, ProviderLevels.tone("paused"))
    }

    @Test fun rowLayout() {
        assertEquals(1, ProviderCardLayout.perRow(400))
        assertEquals(3, ProviderCardLayout.perRow(1100))
        assertEquals(listOf(0 to 0, 0 to 1, 1 to 0), ProviderCardLayout.places(3, 700))
        assertEquals(listOf(0 to 0, 1 to 0, 2 to 0), ProviderCardLayout.places(3, 400))
    }
}
