// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import java.time.Duration
import java.time.Instant
import java.time.LocalTime
import java.time.ZoneId
import java.time.format.DateTimeFormatter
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

    /**
     * The place a card dragged from [from] would land (task 2260, as the Swift monitor's task 2259),
     * found by testing [point] against the cards' [bounds] in 2-D. [bounds] are the card slots in
     * display order, in one coordinate space with [point]. A point inside a slot lands there; a point
     * in a gap or past the last card (still within the cards' bounds) lands on the nearest slot; a
     * point outside all the cards' bounds, or no bounds at all, leaves the card where it was ([from]).
     */
    fun dropIndex(bounds: List<CardBounds>, point: CardPoint, from: Int): Int {
        if (bounds.isEmpty()) return from
        val left = bounds.minOf { it.left }
        val top = bounds.minOf { it.top }
        val right = bounds.maxOf { it.right }
        val bottom = bounds.maxOf { it.bottom }
        if (point.x < left || point.x > right || point.y < top || point.y > bottom) return from
        var best = from
        var bestDistance = Float.POSITIVE_INFINITY
        bounds.forEachIndexed { i, f ->
            val dx = maxOf(f.left - point.x, 0f, point.x - f.right)
            val dy = maxOf(f.top - point.y, 0f, point.y - f.bottom)
            val d = dx * dx + dy * dy
            if (d < bestDistance) { bestDistance = d; best = i }
        }
        return best
    }

    /**
     * The drop strip above slot [index] while a card is dragged from [from] to [to] (task 2260):
     * green with no text above the dragged card's own slot while it has not moved, green with the
     * [dragLabel] above the landing slot once it has, plain everywhere else.
     */
    fun stripState(index: Int, from: Int, to: Int): StripState {
        if (to == from) return StripState(index == from, null)
        return if (index == to) StripState(true, dragLabel(from, to)) else StripState(false, null)
    }
}

/** A card's slot on the page: its left, top, right and bottom edges, in one coordinate space. */
data class CardBounds(val left: Float, val top: Float, val right: Float, val bottom: Float)

/** A pointer position, in the coordinate space of the [CardBounds] it is tested against. */
data class CardPoint(val x: Float, val y: Float)

/** One drop strip while a card is dragged: green or plain, and the label it shows (white) if any. */
data class StripState(val highlighted: Boolean, val text: String?)

/** One window of a card: a small bar, the percentages, the reset and the run-out estimate. */
data class WindowLine(val id: String, val label: String, val fraction: Float?, val used: String, val left: String, val reset: String, val runsOut: String, val tone: ProviderTone = ProviderTone.GREY, val lastKnown: Boolean = false, val age: String = "")

/** The usage a card shows without a disclosure, as plain text lines. */
object ProviderUsage {
    private fun pct(x: Double) = "${Math.round(x)}%"

    fun windows(p: ProviderStatus): List<WindowLine> = p.windows.map { w -> window(w) }

    /** The tone of a window's zone (task 2296): ok green, low yellow, blocked red, else grey. */
    fun zoneTone(zone: String): ProviderTone = when (zone) {
        "ok" -> ProviderTone.GREEN
        "low" -> ProviderTone.YELLOW
        "blocked" -> ProviderTone.RED
        else -> ProviderTone.GREY
    }

    /**
     * "resets in 2 h 14 m, at 15:00" built from the epoch `resets_at` in [zone] (the device's), with the weekday
     * ("at Tue 09:00") when that is not today; the daemon's `resets_text` only when `resets_at` is 0.
     */
    fun resetText(w: UsageWindow, now: Instant = Instant.now(), zone: ZoneId = ZoneId.systemDefault()): String {
        if (!w.has_reset) return ""
        if (w.resets_at <= 0L) return w.resets_text
        val at = Instant.ofEpochSecond(w.resets_at).atZone(zone)
        val secs = w.resets_at - now.epochSecond
        if (secs <= 0) return "resets now"
        val mins = (secs + 59) / 60
        val span = when {
            mins < 60 -> "$mins m"
            mins < 1440 -> "${mins / 60} h ${mins % 60} m"
            else -> "${mins / 1440} d ${(mins % 1440) / 60} h"
        }
        val sameDay = at.toLocalDate() == now.atZone(zone).toLocalDate()
        val pattern = if (sameDay) "HH:mm" else "EEE HH:mm"
        return "resets in $span, at ${DateTimeFormatter.ofPattern(pattern, Locale.US).format(at)}"
    }

    fun window(w: UsageWindow, now: Instant = Instant.now(), zone: ZoneId = ZoneId.systemDefault()): WindowLine {
        if (!w.reported) return WindowLine(w.id, w.label, null, "not reported yet", "", "", "")
        if (w.last_known && !w.has_percent) {
            return WindowLine(w.id, w.label, null, w.resets_text, "", "", "", lastKnown = true, age = w.age)
        }
        val frac = if (w.has_percent) (w.percent / 100).toFloat().coerceIn(0f, 1f) else null
        return WindowLine(
            w.id, w.label, frac,
            if (w.has_percent) "${pct(w.percent)} used" else "no percentage reported",
            if (w.has_percent) "${pct((100 - w.percent).coerceAtLeast(0.0))} left" else "",
            resetText(w, now, zone),
            w.runs_out_text,
            zoneTone(w.zone),
            w.last_known,
            if (w.last_known) w.age else "",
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

    /** "tokens this week: 8.0M", a local model's only usage line; empty when nothing was counted. */
    fun weekLine(p: ProviderStatus): String {
        val t = p.tokens_week ?: return ""
        val lines = t.by_model.ifEmpty { t.by_project }.filter { it.has_input || it.has_output }
        if (lines.isEmpty()) return ""
        return "tokens this week: " + tokensText(lines.sumOf { (if (it.has_input) it.input else 0L) + (if (it.has_output) it.output else 0L) })
    }

    /** The age of the figures: the daemon's text, or that nothing was reported; a local model has neither. */
    fun ageLine(p: ProviderStatus): String = when {
        p.location == "local" -> ""
        p.has_snapshot -> p.age
        else -> "nothing reported yet"
    }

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
            "Balanced: every new task goes to the account furthest behind its schedule, spreading each account's use evenly over its window, whatever its priority." + FISCAL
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
