// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import androidx.compose.runtime.MutableState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.setValue
import androidx.compose.runtime.mutableStateOf
import java.util.Locale
import kotlin.math.min
import kotlin.math.roundToInt
import mason.v1.ProviderLive
import mason.v1.ProviderLivePoint
import mason.v1.ProviderLiveView

/** A figure drawn as words over an optional bar; [fraction] is null when there is nothing to measure it against. */
data class ProviderGauge(val text: String, val fraction: Double?, val caution: Boolean = false)

/**
 * The provider's own share of the GPU over the last 10 minutes. In [samples] x is the place in the
 * 10 minutes (0 oldest, 1 now) and y the percentage, oldest first.
 */
data class ProviderGpuGraph(val samples: List<GraphLayout.Point>, val label: String) {
    companion object {
        const val SPAN_MS = 600_000L

        fun of(points: List<ProviderLivePoint>, endMs: Long): ProviderGpuGraph? {
            val start = if (endMs > SPAN_MS) endMs - SPAN_MS else 0L
            val kept = points.filter { it.has_gpu && it.at_ms >= start }
            val last = kept.lastOrNull() ?: return null
            val samples = kept.map { GraphLayout.Point(min((it.at_ms - start).toDouble() / SPAN_MS, 1.0), it.gpu_percent) }
            val values = kept.map { it.gpu_percent }
            val label = "GPU over the last 10 minutes: now ${ProviderLiveLines.percent(last.gpu_percent)}, " +
                "lowest ${ProviderLiveLines.percent(values.min())}, highest ${ProviderLiveLines.percent(values.max())}"
            return ProviderGpuGraph(samples, label)
        }
    }
}

/**
 * What a local model account's card says in place of the usage windows, as plain values made from
 * `GET /providers/live`, in the words of the Swift monitor. A figure the daemon does not give is
 * null: it has no line.
 */
data class ProviderLiveLines(
    val state: String,
    val failed: Boolean,
    val graph: ProviderGpuGraph?,
    /** The daemon's reason, in the graph's place, when the server's process is not measured. */
    val notMeasured: String?,
    val gpu: String?,
    val shared: String?,
    val cpu: String?,
    val memory: ProviderGauge?,
    val context: ProviderGauge?,
    val speed: String?,
    val waiting: String?,
    /** The daemon's sentence on the server's start or stop, for an account MASON can control. */
    val serverNote: String? = null,
    /** The last start or stop failed: the note is drawn as an error. */
    val serverFailed: Boolean = false,
) {
    companion object {
        /** [labels] are the accounts' headings by name, for "shared with". */
        fun of(p: ProviderLive, labels: Map<String, String> = emptyMap()): ProviderLiveLines {
            val serverFailed = p.can_control && p.server_state == "failed"
            val ownerStopped = ProviderServerControl.ownerStopped(p)
            val state = when {
                ownerStopped -> "server stopped"
                !p.up -> "model server not answering: ${p.down_reason}"
                p.has_model_loaded && !p.model_loaded -> "running, model not loaded"
                p.has_requests_running -> when (val n = p.requests_running) {
                    0 -> "running, idle"
                    1 -> "running, 1 request"
                    else -> "running, $n requests"
                }
                else -> "running"
            }
            val notMeasured = p.not_measured_reason.ifEmpty { null }

            val gpu = listOfNotNull(
                if (p.has_gpu) "GPU ${percent(p.gpu_percent)}" else null,
                if (p.has_machine_gpu) "whole Mac ${percent(p.machine_gpu_percent)}" else null,
            ).joinToString(" · ").ifEmpty { null }

            val memory = when {
                !p.has_memory_used -> null
                p.has_memory_max && p.memory_max_bytes > 0 -> {
                    val f = p.memory_used_bytes.toDouble() / p.memory_max_bytes
                    ProviderGauge("memory ${gb(p.memory_used_bytes)} of ${gb(p.memory_max_bytes)} GB", min(f, 1.0), f >= 0.85)
                }
                else -> ProviderGauge("memory ${gb(p.memory_used_bytes)} GB", null)
            }
            val context = when {
                !p.has_context -> null
                p.context_limit > 0 -> ProviderGauge(
                    "context ${tokens(p.context_used)} of ${tokens(p.context_limit)} tokens",
                    min(p.context_used.toDouble() / p.context_limit, 1.0),
                )
                else -> ProviderGauge("context ${tokens(p.context_used)} tokens", null)
            }

            // The last finished stretch, else the server's own average, as `mason provider list` picks.
            val speed = listOfNotNull(
                when {
                    p.has_last_generation_tps -> "${whole(p.last_generation_tps)} tok/s writing"
                    p.has_generation_tps -> "${whole(p.generation_tps)} tok/s writing"
                    else -> null
                },
                when {
                    p.has_last_prompt_tps -> "${whole(p.last_prompt_tps)} tok/s reading"
                    p.has_prompt_tps -> "${whole(p.prompt_tps)} tok/s reading"
                    else -> null
                },
                if (p.has_cache_share) "${percent(p.cache_share * 100)} of the prompt from cache" else null,
            ).joinToString(" · ").ifEmpty { null }

            val w = p.requests_waiting
            return ProviderLiveLines(
                state = state,
                failed = serverFailed || (!p.up && !ownerStopped),
                serverNote = if (p.can_control) p.server_note.ifEmpty { null } else null,
                serverFailed = serverFailed,
                graph = if (notMeasured == null) ProviderGpuGraph.of(p.points, p.at_ms) else null,
                notMeasured = notMeasured,
                gpu = gpu,
                shared = if (p.shared_with.isEmpty()) null
                else "shared with ${p.shared_with.joinToString(", ") { labels[it] ?: it }}, cannot be split",
                cpu = if (p.has_cpu) {
                    String.format(Locale.ROOT, "CPU %.1f of %d cores (%s)", p.cpu_cores_used, p.cores, percent(p.cpu_percent))
                } else null,
                memory = memory,
                context = context,
                speed = speed,
                waiting = if (p.has_requests_waiting && w > 0) "$w request${if (w == 1) "" else "s"} waiting" else null,
            )
        }

        fun percent(v: Double): String = "${v.roundToInt()}%"

        private fun whole(v: Double) = String.format(Locale.ROOT, "%.0f", v)

        private fun gb(bytes: Long) = whole(bytes.toDouble() / (1L shl 30))

        private fun tokens(n: Long): String = when {
            n < 1000 -> n.toString()
            n < 999_500 -> "${whole(n / 1e3)}k"
            else -> String.format(Locale.ROOT, "%.1fM", n / 1e6)
        }
    }
}

/**
 * The server button on the card of an account whose model server the owner can stop and start, as
 * plain values made from the live row, in the words of the Swift monitor.
 */
data class ProviderServerControl(
    val title: String,
    /** null: the button is disabled (the server is starting). */
    val action: Action?,
    /** What "Stop server" asks first; null when no session is running. */
    val ask: Ask? = null,
) {
    enum class Action {
        STOP, START,

        /** Cancels a stop that waits for its sessions. */
        KEEP_RUNNING,
    }

    data class Ask(val question: String, val whenFinished: String) {
        companion object {
            const val NOW = "Stop now"
            const val CANCEL = "Cancel"
        }
    }

    /** The button's hover help. */
    val help: String? get() = if (action == Action.STOP) STOP_HELP else null

    companion object {
        const val STOP_HELP = "Frees the model's memory. It starts again at the next login."
        const val PAUSE_HELP = "No new work; the model stays in memory."

        /** null when the card has no such button: no row yet, an account MASON cannot control, or a user who may not act. */
        fun of(row: ProviderLive?, canAct: Boolean): ProviderServerControl? {
            if (!canAct || row == null || !row.can_control) return null
            return when (row.server_state) {
                "running" -> {
                    val n = row.sessions_running
                    val ask = when {
                        n <= 0 -> null
                        n == 1 -> Ask("1 task is using this model.", "Stop when it has finished")
                        else -> Ask("$n tasks are using this model.", "Stop when they have finished")
                    }
                    ProviderServerControl("Stop server", Action.STOP, ask)
                }
                "stopped", "failed" -> ProviderServerControl("Start server", Action.START)
                "starting" -> ProviderServerControl("Starting…", null)
                "stopping" -> ProviderServerControl("Keep running", Action.KEEP_RUNNING)
                else -> null
            }
        }

        /** Stopped because the owner asked, not because it fell over: the daemon's note says which. */
        fun ownerStopped(row: ProviderLive?): Boolean =
            row != null && row.can_control && row.server_state == "stopped" && row.server_note.startsWith("stopped by the owner")
    }
}

/**
 * The live view, one observable slot per account, so that an answer redraws only the cards of the
 * accounts it lists: a card reads its own slot and nothing reads them all. UI thread only.
 */
class ProviderLiveStore {
    private val slots = HashMap<String, MutableState<ProviderLive?>>()

    /** The last view listed an account. */
    var listsAccounts by mutableStateOf(false)
        private set

    fun slot(name: String): MutableState<ProviderLive?> = slots.getOrPut(name) { mutableStateOf(null) }

    fun apply(view: ProviderLiveView) {
        listsAccounts = view.providers.isNotEmpty()
        val listed = view.providers.map { it.name }.toSet()
        view.providers.forEach { slot(it.name).value = it }
        slots.forEach { (name, s) -> if (name !in listed) s.value = null }
    }
}
