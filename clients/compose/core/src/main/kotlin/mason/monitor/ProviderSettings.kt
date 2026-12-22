// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import org.json.JSONArray
import org.json.JSONException
import org.json.JSONObject

/** One use of a tier: a step of a project's definition, or a session MASON starts itself. */
data class TierUse(val kind: String, val name: String, val project: String, val description: String) {
    val internal: Boolean get() = kind == "internal"
}

/** A project's own `[provider.<adapter>]` override of a cell. */
data class TierOverride(val project: String, val model: String, val effort: String) {
    /** "project star: sonnet" */
    val text: String get() = "project $project: " + model.ifEmpty { "CLI default" } + if (effort.isEmpty()) "" else " ($effort)"
}

/** One row of the mapping: a tier at a level, or a diagnosis. */
data class TierRow(
    val tier: String,
    val level: String,
    val model: String,
    val effort: String,
    val source: String,
    val overrides: List<TierOverride>,
    val uses: List<TierUse>,
    val hasCounts: Boolean,
    val sessions: Long,
    val tasks: Long,
    val tokens: Long,
    val share: Double,
    val idle: Boolean,
) {
    /** MASON's name for the cell: "deep high", "diagnose", "repeat diagnose". */
    val title: String get() = if (tier == "repeat_diagnose") "repeat diagnose" else if (level.isEmpty()) tier else "$tier $level"

    /** The cell the SetTierModel command names; null for the one that has no cell of its own. */
    val settable: Boolean get() = tier != "repeat_diagnose"
    val key: String get() = "$tier/$level"
}

/** One model of the adapter, with the facts of its ? popover. */
data class ModelOption(
    val model: String,
    val name: String,
    val cliDefault: Boolean,
    val description: String,
    val contextWindow: Long,
    val weekSummary: String,
    val weekSessions: Long,
    val sharePercent: Double,
    val avgTokensPerSession: Long,
    val weekTokens: Long,
)

/** `GET /providers/{name}/models`: which model MASON calls for each tier of one account. */
data class ProviderModels(
    val account: String,
    val adapter: String,
    val shared: Boolean,
    val sharedText: String,
    val rows: List<TierRow>,
    /** Strongest first, as the daemon sends them. */
    val models: List<ModelOption>,
) {
    fun row(tier: String, level: String): TierRow? = rows.firstOrNull { it.tier == tier && it.level == level }
    fun option(model: String): ModelOption? = models.firstOrNull { it.model == model && !it.cliDefault } ?: models.firstOrNull { it.model == model }

    companion object {
        fun parse(json: String): ProviderModels? = try { of(JSONObject(json)) } catch (e: JSONException) { null }

        fun of(o: JSONObject): ProviderModels = ProviderModels(
            account = o.optString("account"),
            adapter = o.optString("adapter"),
            shared = o.optBoolean("shared"),
            sharedText = o.optString("shared_text"),
            rows = objects(o.optJSONArray("rows")).map(::row),
            models = objects(o.optJSONArray("models")).map(::option),
        )

        private fun objects(a: JSONArray?): List<JSONObject> = if (a == null) emptyList() else (0 until a.length()).mapNotNull { a.optJSONObject(it) }

        private fun row(o: JSONObject): TierRow {
            val week = o.optJSONObject("last_7_days")
            return TierRow(
                tier = o.optString("tier"), level = o.optString("level"), model = o.optString("model"),
                effort = o.optString("effort"), source = o.optString("source"),
                overrides = objects(o.optJSONArray("overrides")).map { TierOverride(it.optString("project"), it.optString("model"), it.optString("effort")) },
                uses = objects(o.optJSONArray("uses")).map { TierUse(it.optString("kind"), it.optString("name"), it.optString("project"), it.optString("description")) },
                hasCounts = week != null,
                sessions = week?.optLong("sessions") ?: 0, tasks = week?.optLong("tasks") ?: 0,
                tokens = week?.optLong("tokens") ?: 0, share = week?.optDouble("share", 0.0) ?: 0.0,
                idle = o.optBoolean("idle"),
            )
        }

        private fun option(o: JSONObject): ModelOption {
            val w = o.optJSONObject("week")
            return ModelOption(
                model = o.optString("model"), name = o.optString("name"), cliDefault = o.optBoolean("cli_default"),
                description = o.optString("description"), contextWindow = o.optLong("context_window"),
                weekSummary = w?.optString("summary") ?: "", weekSessions = w?.optLong("sessions") ?: 0,
                sharePercent = w?.optDouble("share_percent", 0.0) ?: 0.0,
                avgTokensPerSession = w?.optLong("avg_tokens_per_session") ?: 0,
                weekTokens = (w?.optLong("input") ?: 0) + (w?.optLong("output") ?: 0) + (w?.optLong("cache_read") ?: 0) + (w?.optLong("cache_write") ?: 0),
            )
        }
    }
}

/** What the Provider settings dialog shows, as plain values. */
object ProviderSettings {
    val groupOrder = listOf("deep", "light", "strong")

    /** The list's groups: deep, light, strong (each with its levels, low to high), then diagnose and repeat diagnose. */
    fun groups(rows: List<TierRow>): List<Pair<String, List<TierRow>>> {
        val levels = listOf("low", "medium", "high")
        val tiers = groupOrder.map { t -> t to rows.filter { it.tier == t }.sortedBy { levels.indexOf(it.level) } }
        val diag = listOf("diagnose", "repeat_diagnose").mapNotNull { d -> rows.firstOrNull { it.tier == d }?.let { r -> r.title to listOf(r) } }
        return (tiers + diag).filter { it.second.isNotEmpty() }
    }

    /** The accounts in priority order, as the cards are. */
    fun accounts(statuses: List<mason.v1.ProviderStatus>): List<String> = ProviderCards.ordered(statuses).map { it.name }

    /** The dropdown's entries: the built-in table first, then the adapter's models, the strongest first. */
    fun choices(v: ProviderModels, row: TierRow): List<ModelChoice> {
        val builtIn = ModelChoice("", "Built-in" + if (row.source == "built-in" && row.model.isNotEmpty()) " (${row.model})" else "")
        val offered = v.models.map { ModelChoice(it.model, it.name.ifEmpty { it.model }) }
        // A CLI default entry writes the same empty model as the built-in one; the daemon reads both as "no cell".
        return listOf(builtIn) + offered
    }

    /** The label of the choice in use. */
    fun current(v: ProviderModels, row: TierRow): String = when {
        row.model.isNotEmpty() -> v.option(row.model)?.name?.ifEmpty { null } ?: row.model
        row.source == "built-in" -> "Built-in"
        else -> v.models.firstOrNull { it.cliDefault }?.name ?: "CLI default"
    }

    /** "effort: high", or "" when none is passed. */
    fun effortText(row: TierRow): String = if (row.effort.isEmpty()) "" else "effort: ${row.effort}"

    /** Cells dim when no session used them in 30 days. */
    fun dimmed(row: TierRow): Boolean = row.idle

    fun usesText(u: TierUse): String = if (u.internal) "${u.name}: ${u.description}" else "${u.project}: ${u.name}"

    fun countsText(row: TierRow): String =
        if (!row.hasCounts) "no counts for this row"
        else "last 7 days: ${row.sessions} sessions, ${row.tasks} tasks, ${row.tokens} tokens, ${"%.0f".format(java.util.Locale.ROOT, row.share * 100)}% of this adapter's sessions"

    fun contextText(tokens: Long): String = when {
        tokens <= 0 -> "context window not known"
        tokens >= 1_000_000 -> "context window ${"%.1f".format(java.util.Locale.ROOT, tokens / 1_000_000.0).removeSuffix(".0")}M tokens"
        tokens >= 1000 -> "context window ${tokens / 1000}k tokens"
        else -> "context window $tokens tokens"
    }

    fun modelWeekText(o: ModelOption): String =
        if (o.weekSessions == 0L) "no sessions in 7 days"
        else "${o.weekTokens} tokens, ${"%.0f".format(java.util.Locale.ROOT, o.sharePercent)}% of this adapter's tokens, ${o.avgTokensPerSession} tokens per session on average"
}

data class ModelChoice(val model: String, val label: String)
