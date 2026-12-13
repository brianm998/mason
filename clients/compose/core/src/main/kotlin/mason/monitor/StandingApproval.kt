// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.Approval
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.Locale

/** How long an "Always allow" lasts: the menu's choices, 4 hours by default (#2498, as the Swift monitor's #2497). */
enum class StandingDuration(val hours: Int?, val label: String) {
    HOUR1(1, "1 hour"),
    HOURS4(4, "4 hours"),
    HOURS8(8, "8 hours"),
    HOURS24(24, "24 hours"),
    WEEK1(168, "1 week"),
    UNTIL_OFF(null, "until I turn it off");

    /** The request body the daemon reads: `{"hours":N}` or `{"hours":null}`. */
    val body: String get() = "{\"hours\":${hours ?: "null"}}"

    companion object { val DEFAULT = HOURS4 }
}

/** One project's standing approval as the daemon reports it (`GET /self`, `standing_approvals`). */
data class StandingApproval(val project: String, val by: String, val at: Long, val expiresAt: Long?) {
    /** "2h 10m left", "until turned off", or "ending now"; [nowMs] is the daemon's clock. */
    fun remaining(nowMs: Long): String {
        val e = expiresAt ?: return "until turned off"
        if (e <= nowMs) return "ending now"
        val mins = ((e - nowMs + 59_999) / 60_000).toInt()
        val d = mins / 1440
        val h = (mins % 1440) / 60
        val m = mins % 60
        return when {
            d > 0 -> if (h > 0) "${d}d ${h}h left" else "${d}d left"
            h > 0 -> if (m > 0) "${h}h ${m}m left" else "${h}h left"
            else -> "${m}m left"
        }
    }

    /** "Standing approval on: mason, 2h 10m left". */
    fun notice(nowMs: Long): String = "Standing approval on: $project, ${remaining(nowMs)}"

    companion object {
        /** Parse `GET /self`. */
        @Suppress("UNCHECKED_CAST")
        fun list(json: String): List<StandingApproval> {
            val v = Codec.json(json) ?: return emptyList()
            val rows = v["standing_approvals"] as? List<Map<String, Any?>> ?: return emptyList()
            return rows.mapNotNull {
                if (it["on"] as? Boolean == false) return@mapNotNull null
                val p = it["project"] as? String ?: return@mapNotNull null
                StandingApproval(p, it["by"] as? String ?: "?", (it["at"] as? Number)?.toLong() ?: 0, (it["expires_at"] as? Number)?.toLong())
            }.sortedBy { it.project }
        }
    }
}

/** Whether a waiting change can be covered by a standing approval: only a protected-only change the daemon could read. */
object StandingRules {
    const val WEAKENING_REASON = "a change that weakens a check always needs approval of that exact diff"
    const val UNREADABLE_REASON = "a change that could not be read always needs approval of that exact diff"

    /** Null when the wait is coverable, else the sentence the card shows. */
    fun whyNot(a: Approval): String? {
        if (a.kind != "hold") return "only a change to MASON's own rules can be covered"
        if (a.diff_hash == "unreadable" || a.lines.any { "could not be read" in it }) return UNREADABLE_REASON
        // Protected lines read "touches <file> (<why>)"; a weakening finding reads "<kind> at <file> (<detail>)".
        val weakens = a.lines.any { !it.startsWith("touches ") && " at " in it && " (" in it }
        return if (weakens) WEAKENING_REASON else null
    }

    fun coverable(a: Approval): Boolean = whyNot(a) == null
}

/** The owner pressed Always allow and has not confirmed yet. */
data class StandingAsk(val project: String, val duration: StandingDuration) {
    /** The end time as "Tue 14:30" in [zone]; null for no end. */
    fun until(nowMs: Long, zone: ZoneId = ZoneId.systemDefault()): String? {
        val h = duration.hours ?: return null
        val f = DateTimeFormatter.ofPattern("EEE HH:mm", Locale.US).withZone(zone)
        return f.format(Instant.ofEpochMilli(nowMs + h * 3_600_000L))
    }

    /** The confirmation's text; nothing is granted until it is confirmed. */
    fun confirmText(nowMs: Long, zone: ZoneId = ZoneId.systemDefault()): String {
        val tail = "Changes that weaken a check will still ask. You can turn this off at any time in Settings > Approvals."
        val u = until(nowMs, zone)
        return if (u != null) {
            "Stop asking about changes to MASON's own rules in $project for ${duration.label}? Protected-only changes will land without asking until $u. $tail"
        } else {
            "Stop asking about changes to MASON's own rules in $project ${duration.label}? Protected-only changes will land without asking until you turn it off. $tail"
        }
    }
}
