// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import java.util.Locale
import mason.v1.ProviderStatus
import mason.v1.TokenLine
import mason.v1.UsageTokens
import mason.v1.UsageWindow

/** How a card level is coloured: the band's tone, and the symbol drawn beside the heading. */
enum class LevelTone { OK, WARN, BAD, MUTED }

object ProviderLevels {
    fun tone(level: String): LevelTone = when (level) {
        "ok" -> LevelTone.OK
        "low", "extra", "waiting", "full" -> LevelTone.WARN
        "down", "not_logged_in" -> LevelTone.BAD
        else -> LevelTone.MUTED
    }

    fun symbol(level: String): String = when (level) {
        "ok" -> "●"
        "low" -> "◐"
        "extra" -> "$"
        "full" -> "◼"
        "waiting" -> "◔"
        "paused" -> "❚❚"
        "down", "not_logged_in" -> "✕"
        else -> "?"
    }
}

/** What the page says of the card's place in the order and of a card being dragged. */
object ProviderOrder {
    /** "Preferred provider" for the first card, then "2nd", "3rd", "4th", ... */
    fun label(index: Int): String {
        if (index <= 0) return "Preferred provider"
        val n = index + 1
        val suffix = if (n % 100 in 11..13) "th" else when (n % 10) { 1 -> "st"; 2 -> "nd"; 3 -> "rd"; else -> "th" }
        return "$n$suffix"
    }

    /** The status at the drop place of a card moved from [from] to [to]; null when it stays. */
    fun dragLabel(from: Int, to: Int): String? = when {
        from == to || from < 0 || to < 0 -> null
        to == 0 -> "Top priority"
        to < from -> "Increase priority"
        else -> "Reduce priority"
    }
}

/** One window of a card: a small bar, the percentages, the reset and the run-out estimate. */
data class WindowLine(val id: String, val label: String, val fraction: Float?, val used: String, val left: String, val reset: String, val runsOut: String)

/** The usage a card shows without a disclosure, as plain text lines. */
object ProviderUsage {
    private fun pct(x: Double) = "${Math.round(x)}%"

    fun windows(p: ProviderStatus): List<WindowLine> = p.windows.map { w -> window(w) }

    fun window(w: UsageWindow): WindowLine {
        if (!w.reported) return WindowLine(w.id, w.label, null, "not reported yet", "", "", "")
        val frac = if (w.has_percent) (w.percent / 100).toFloat().coerceIn(0f, 1f) else null
        return WindowLine(
            w.id, w.label, frac,
            if (w.has_percent) "${pct(w.percent)} used" else "no percentage reported",
            if (w.has_percent) "${pct((100 - w.percent).coerceAtLeast(0.0))} left" else "",
            if (w.has_reset) w.resets_text else "",
            w.runs_out_text,
        )
    }

    /** Input + output tokens of one period; null when nothing was counted. */
    fun tokenTotal(t: UsageTokens?): Long? {
        val lines: List<TokenLine> = t?.by_model.orEmpty()
        if (lines.isEmpty()) return null
        return lines.sumOf { (if (it.has_input) it.input else 0L) + (if (it.has_output) it.output else 0L) }
    }

    fun tokensText(n: Long): String = when {
        n < 1000 -> n.toString()
        n < 1_000_000 -> String.format(Locale.ROOT, "%.1fk", n / 1e3)
        else -> String.format(Locale.ROOT, "%.1fM", n / 1e6)
    }

    /** "tokens: 1.2M this window, 8.0M this week"; empty when neither is reported. */
    fun tokensLine(p: ProviderStatus): String {
        val parts = mutableListOf<String>()
        tokenTotal(p.tokens_window)?.let { parts += "${tokensText(it)} this window" }
        tokenTotal(p.tokens_week)?.let { parts += "${tokensText(it)} this week" }
        return if (parts.isEmpty()) "" else "tokens: " + parts.joinToString(", ")
    }

    private fun usd(x: Double) = String.format(Locale.ROOT, "\$%.2f", x)

    /** Money left: credits (with the cycle reset date), api budget; empty for other accounts. */
    fun moneyLine(p: ProviderStatus, zone: java.time.ZoneId = java.time.ZoneId.systemDefault()): String {
        val s = p.spend ?: return ""
        if (s.has_credit_left) {
            val date = if (s.cycle_resets_at > 0) {
                ", cycle resets " + java.time.format.DateTimeFormatter.ofPattern("MMM d", Locale.US)
                    .format(java.time.Instant.ofEpochSecond(s.cycle_resets_at).atZone(zone))
            } else ""
            return "${usd(s.credit_left_usd)} credit left this cycle$date"
        }
        if (s.has_budget_left) return "${usd(s.budget_left_usd)} budget left this month"
        return ""
    }

    /** "costing extra" while work started now is billed beyond the plan. */
    fun extraLine(p: ProviderStatus): String = if (p.costs_extra_now) "costing extra" else ""

    /** The age of the figures: the daemon's text, or that nothing was reported. */
    fun ageLine(p: ProviderStatus): String = if (p.has_snapshot) p.age else "nothing reported yet"

    /** The card heading: the owner's label, else the name. */
    fun heading(p: ProviderStatus): String = p.label.ifEmpty { p.name }
}

/** The policy words and their hover help (the policy works together with the routing mode). */
object ProviderPolicy {
    fun isSpeed(p: String) = p == "speed"
    fun title(p: String): String = if (isSpeed(p)) "Speed" else "Fiscal restraint"
    fun header(p: String): String = "Policy: ${title(p)}"
    fun switchLabel(p: String): String = "Switch to " + if (isSpeed(p)) "fiscal restraint" else "speed"

    const val FISCAL_HELP = "Fiscal restraint: MASON never starts a session that costs extra money: pay-per-use (api) accounts, " +
        "a subscription past its plan limit with overage allowed, or a credits account past its prepaid amount. " +
        "Tasks wait for a free account instead."
    const val SPEED_HELP = "Speed: when work is waiting MASON uses every account, including ones that bill per use or past plan " +
        "limits. Depending on how your accounts are set up, this can add charges with those LLM providers."
    const val ROUTING_NOTE = "The policy works together with the routing mode (Preferred always, Preferred normally, Preferred or Balanced): " +
        "the mode picks the account, and fiscal restraint still refuses any session that costs extra."

    fun help(p: String): String = (if (isSpeed(p)) SPEED_HELP else FISCAL_HELP) + " " + ROUTING_NOTE
    fun switchHelp(p: String): String = help(ProviderCards.otherPolicy(p))
}

/** The four routing modes (which account new work goes to), their names, hover help and request body. */
object ProviderRouting {
    const val DEFAULT = "preferred-always"
    val modes = listOf("preferred-always", "preferred-normally", "preferred", "balanced")

    fun isKnown(m: String) = m in modes
    fun title(m: String): String = when (m) {
        "preferred-always" -> "Preferred always"
        "preferred-normally" -> "Preferred normally"
        "preferred" -> "Preferred"
        "balanced" -> "Balanced"
        else -> m
    }
    fun header(m: String): String = "Routing: ${title(m)}"

    private const val FISCAL = " Under fiscal restraint no mode ever starts a session that costs extra money; " +
        "under speed the modes only decide the order."
    fun help(m: String): String = when (m) {
        "preferred-always" ->
            "Preferred always: every new task goes to the highest-priority account that can take work, until it is full." + FISCAL
        "preferred-normally" ->
            "Preferred normally: like preferred always, but once the preferred account's worst window passes its critical level " +
                "a rising share of new tasks moves to the next accounts." + FISCAL
        "preferred" ->
            "Preferred: like preferred normally, but the shift starts earlier, at the account's warning level." + FISCAL
        "balanced" ->
            "Balanced: every new task goes to the account under the least pressure, whatever its priority." + FISCAL
        else -> m
    }

    /** The body of the request that sets the mode. */
    fun body(m: String): String = Codec.body(mapOf("routing" to m))
}

/** The row layout of the cards: fixed width, wrapping; below [compactBelowDp] one vertical list. */
object ProviderCardLayout {
    const val widthDp = 320
    const val compactBelowDp = 520
    const val gapDp = 16

    /** Cards per row in a window [availableDp] wide (at least 1; 1 in the compact layout). */
    fun perRow(availableDp: Int): Int =
        if (availableDp < compactBelowDp) 1 else maxOf(1, (availableDp + gapDp) / (widthDp + gapDp))

    /** The places of [count] cards: (row, column), highest priority first, left to right. */
    fun places(count: Int, availableDp: Int): List<Pair<Int, Int>> {
        val n = perRow(availableDp)
        return (0 until count).map { it / n to it % n }
    }
}
