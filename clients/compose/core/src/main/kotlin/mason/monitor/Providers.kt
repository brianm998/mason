// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import androidx.compose.runtime.getValue
import androidx.compose.runtime.setValue
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.Locale
import mason.v1.ProviderMeasured
import mason.v1.ProviderStatus
import mason.v1.TaskRow
import org.json.JSONObject

/** The daemon's `availability` word. */
enum class ProviderAvailability(val word: String) {
    ACCEPTING("accepting"), FULL("full"), WAITING("waiting"), PAUSED("paused"),
    NOT_LOGGED_IN("not_logged_in"), DOWN("down"), UNKNOWN("");

    companion object {
        fun of(word: String): ProviderAvailability = entries.firstOrNull { it.word == word && it != UNKNOWN } ?: UNKNOWN
    }
}

/** One card of the Providers screen as plain values, so its states can be tested without a view. */
data class ProviderCard(
    val name: String,
    val adapterModel: String,
    val priceCategory: String,
    val tierSpeed: String,
    val measured: String,
    val availability: ProviderAvailability,
    val availabilityText: String,
    val costsExtra: Boolean,
    val sessions: String,
    val priority: Long?,
    /** New work is held back for pacing (the daemon's `paced`): not drawn as plain accepting. */
    val paced: Boolean = false,
    /** The daemon's sentence on the sessions that moved off this account, or "". */
    val movedText: String = "",
    /** A model that runs on the owner's own machines (`location` "local"): no subscription windows. */
    val local: Boolean = false,
) {
    val paused: Boolean get() = availability == ProviderAvailability.PAUSED

    companion object {
        fun of(p: ProviderStatus, zone: ZoneId = ZoneId.systemDefault()): ProviderCard {
            val adapter = p.adapter_name
            val a = ProviderAvailability.of(p.availability)
            var t = p.tier.ifEmpty { "tier not set" }
            t += if (p.speed_tps > 0) String.format(Locale.ROOT, ", %.0f tok/s (as given)", p.speed_tps) else ", speed not given"
            return ProviderCard(
                name = p.name,
                adapterModel = if (p.model.isEmpty()) adapter else "$adapter · ${p.model}",
                priceCategory = category(p.billing, p.overage),
                tierSpeed = t,
                measured = p.measured?.let { measuredText(it) } ?: "",
                availability = a,
                availabilityText = describe(a, p, zone),
                costsExtra = p.costs_extra_now,
                sessions = "${p.sessions_used} of ${p.sessions_limit} sessions",
                priority = if (p.has_priority) p.priority else null,
                paced = p.paced,
                movedText = p.moved_text,
                local = p.location == "local",
            )
        }

        fun category(billing: String, overage: String): String = when (billing) {
            "free" -> "free"
            "subscription" -> if (overage == "allow") "subscription with overage" else "subscription"
            "credits" -> "credits"
            "api" -> "paid"
            else -> billing
        }

        private val clock = DateTimeFormatter.ofPattern("MMM d, h:mm a", Locale.US)

        fun describe(a: ProviderAvailability, p: ProviderStatus, zone: ZoneId): String {
            val why = if (p.availability_reason.isEmpty()) "" else " (${p.availability_reason})"
            return when (a) {
                // Pacing, or why it is set aside: the daemon's words.
                ProviderAvailability.ACCEPTING -> p.pacing_text.ifEmpty { "can take a session now" }
                ProviderAvailability.FULL -> "all sessions in use$why"
                ProviderAvailability.WAITING ->
                    if (p.has_available_until) {
                        "waiting until " + clock.format(Instant.ofEpochMilli(p.available_until_ms).atZone(zone)) + why
                    } else "waiting, end time unknown$why"
                ProviderAvailability.PAUSED -> "paused$why"
                ProviderAvailability.NOT_LOGGED_IN -> "not logged in$why"
                ProviderAvailability.DOWN -> "down$why"
                ProviderAvailability.UNKNOWN -> p.status.ifEmpty { "status unknown" }
            }
        }

        fun measuredText(m: ProviderMeasured): String {
            if (m.steps == 0) return "nothing measured yet (${m.days} days)"
            val parts = mutableListOf<String>()
            if (m.has_mean_duration) parts += "mean ${Format.duration(m.mean_duration_ms)} per step"
            if (m.has_tokens_per_step) parts += "${countText(m.tokens_per_step)} tokens per step"
            parts += "${m.landed} of ${m.tasks} tasks landed"
            return parts.joinToString(", ") + " (${m.days} days)"
        }

        private fun countText(n: Long): String = when {
            n < 1000 -> n.toString()
            n < 1_000_000 -> String.format(Locale.ROOT, "%.1fk", n / 1e3)
            else -> String.format(Locale.ROOT, "%.1fM", n / 1e6)
        }
    }
}

/**
 * One task an account is serving now (task 2181, from `ProviderStatus.serving`): [link] is the
 * "#id title" part that opens the task, [detail] the rest; a [waiting] one is drawn muted.
 */
data class ServingLine(val task: Long, val link: String, val detail: String, val waiting: Boolean) {
    val text: String get() = if (detail.isEmpty()) link else "$link · $detail"
}

object ProviderServing {
    /** The card's lines: the daemon's order (running first, then waiting; oldest first in each). */
    fun lines(p: ProviderStatus, nowMs: Long): List<ServingLine> = p.serving.map { t ->
        val parts = mutableListOf<String>()
        if (t.project.isNotEmpty()) parts += t.project
        if (t.waiting) parts += "waiting for a session" else if (t.step.isNotEmpty()) parts += t.step
        if (!t.waiting && t.model.isNotEmpty()) parts += t.model
        if (t.since_ms > 0 && nowMs >= t.since_ms) parts += Format.duration(nowMs - t.since_ms)
        val link = if (t.title.isEmpty()) "#${t.task}" else "#${t.task} ${t.title}"
        ServingLine(t.task, link, parts.joinToString(" · "), t.waiting)
    }

    /** The heading over a card's lines; null when it serves nothing (the card then says nothing more). */
    fun heading(p: ProviderStatus): String? {
        if (p.serving.isEmpty()) return null
        val running = p.serving.count { !it.waiting }
        val waiting = p.serving.size - running
        return if (waiting == 0) "Serving $running" else "Serving $running, $waiting waiting"
    }

    /** How many accounts the monitor knows of: the usage view's providers. */
    fun accounts(ps: List<ProviderStatus>): Int = ps.map { it.name }.distinct().size

    /** The account label on a task row: only when more than one account exists and the row has one. */
    fun rowLabel(row: TaskRow, accounts: Int): String? =
        if (accounts > 1 && row.account.isNotEmpty()) row.account else null

    /** The task page's Account line; null before any step needed an LLM. */
    fun pageLine(row: TaskRow): String? = if (row.account.isEmpty()) null else "Account: ${row.account}"
}

/** A task waiting at an account's limit. [text] is the daemon's own sentence. */
data class ProviderWaitRow(
    val task: Long, val title: String, val account: String, val text: String,
    /** The account the daemon would start the task on now (`TaskRow.move_offered`); "" when it offers no move. */
    val offered: String = "",
    /** Why it offers none (`TaskRow.move_refusal`). */
    val refusal: String = "",
) {
    /** The Move button is enabled only when the daemon names an account. */
    val canMove: Boolean get() = offered.isNotEmpty()
    /** The button's label: "Move to codex", else the plain words (the button is then disabled). */
    val moveLabel: String get() = if (canMove) "Move to $offered" else "Move to another provider"
}

object ProviderCards {
    /** The cards in the owner's priority order; those with no priority last, in the daemon's order. */
    fun ordered(ps: List<ProviderStatus>, zone: ZoneId = ZoneId.systemDefault()): List<ProviderCard> =
        ps.map { ProviderCard.of(it, zone) }.withIndex()
            .sortedWith(compareBy<IndexedValue<ProviderCard>> { it.value.priority == null }
                .thenBy { it.value.priority ?: 0L }.thenBy { it.index })
            .map { it.value }

    /** The names after dragging the card at [from] to place [to] (an index in the list after the move). */
    fun move(names: List<String>, from: Int, to: Int): List<String> {
        if (from !in names.indices || to !in names.indices || from == to) return names
        val out = names.toMutableList()
        out.add(to, out.removeAt(from))
        return out
    }

    /** Whether some other account can take a session now, so "Move to another provider" has a place to go. */
    fun anyAccepting(cards: List<ProviderCard>, except: String? = null): Boolean =
        cards.any { it.availability == ProviderAvailability.ACCEPTING && it.name != except }

    /** The tasks waiting at a provider limit, from their `why_waiting` sentence. */
    fun waits(rows: List<TaskRow>): List<ProviderWaitRow> = rows.mapNotNull { r ->
        val w = r.why_waiting
        val start = "waiting for "
        if (!w.startsWith(start)) return@mapNotNull null
        val end = w.indexOf(" limit", start.length)
        if (end < 0) return@mapNotNull null
        ProviderWaitRow(r.id, r.title, w.substring(start.length, end), w, r.move_offered, r.move_refusal)
    }

    /**
     * The policy the switch turns to: `speed` <-> `fiscal-restraint`. A daemon from before task
     * 2187 says `spending`, the old name of fiscal restraint.
     */
    fun otherPolicy(p: String): String = when (p) {
        "speed" -> "fiscal-restraint"
        "fiscal-restraint", "fiscal_restraint", "spending" -> "speed"
        else -> "speed"
    }
}

/** What `GET /providers/adapters` says of one adapter. */
data class AdapterInfo(
    val name: String, val install: String, val login: String, val loginNote: String,
    val billing: List<String>, val envFile: String,
) {
    companion object {
        fun list(json: String): List<AdapterInfo> = try {
            val a = JSONObject(json).optJSONArray("adapters")
            (0 until (a?.length() ?: 0)).map { i ->
                val o = a!!.getJSONObject(i)
                val b = o.optJSONArray("billing")
                AdapterInfo(
                    o.optString("name"), o.optString("install"), o.optString("login"), o.optString("login_note"),
                    (0 until (b?.length() ?: 0)).map { b!!.getString(it) }, o.optString("env_file"),
                )
            }
        } catch (e: org.json.JSONException) { emptyList() }
    }
}

/** The result of a provider's smoke test. */
data class ProviderTestResult(val state: String, val lines: List<String>) {
    val running: Boolean get() = state == "running"

    companion object {
        fun parse(json: String): ProviderTestResult? = try {
            val o = JSONObject(json)
            val t = o.optJSONObject("test") ?: o
            if (!t.has("state")) null else {
                val l = t.optJSONArray("lines")
                ProviderTestResult(t.getString("state"), (0 until (l?.length() ?: 0)).map { l!!.getString(it) })
            }
        } catch (e: org.json.JSONException) { null }
    }
}

/** The + dialog's state: the choices, the body for `POST /providers`, and what the daemon said. */
class AddProviderForm {
    var adapters by androidx.compose.runtime.mutableStateOf(emptyList<AdapterInfo>())
    var name by androidx.compose.runtime.mutableStateOf("")
    var adapter by androidx.compose.runtime.mutableStateOf("")
    var billing by androidx.compose.runtime.mutableStateOf("")
    var model by androidx.compose.runtime.mutableStateOf("")
    var envFile by androidx.compose.runtime.mutableStateOf("")
    var monthlyBudget by androidx.compose.runtime.mutableStateOf("")
    var monthlyCredit by androidx.compose.runtime.mutableStateOf("")
    /** True once the daemon has taken the account (Test needs it to exist). */
    var added by androidx.compose.runtime.mutableStateOf(false)
    var busy by androidx.compose.runtime.mutableStateOf(false)
    var refusal by androidx.compose.runtime.mutableStateOf<String?>(null)
    var test by androidx.compose.runtime.mutableStateOf<ProviderTestResult?>(null)

    val chosen: AdapterInfo? get() = adapters.firstOrNull { it.name == adapter }
    val billingChoices: List<String> get() = chosen?.billing ?: emptyList()
    val canSubmit: Boolean get() = !busy && name.isNotBlank() && chosen != null && billing in billingChoices

    /** Pick an adapter: its first billing kind and its env file are the starting answers. */
    fun choose(a: String) {
        adapter = a
        billing = chosen?.billing?.firstOrNull() ?: ""
        envFile = chosen?.envFile ?: ""
    }

    fun body(): String {
        val m = JSONObject()
        m.put("name", name.trim()); m.put("adapter", adapter); m.put("billing", billing)
        if (model.isNotEmpty()) m.put("model", model)
        if (envFile.isNotEmpty()) m.put("env_file", envFile)
        if (billing == "api") monthlyBudget.toDoubleOrNull()?.let { m.put("monthly_budget_usd", it) }
        if (billing == "credits") monthlyCredit.toDoubleOrNull()?.let { m.put("monthly_credit_usd", it) }
        return m.toString()
    }
}
