// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import org.json.JSONObject

/*
 * Sound and speech (Part 19), without any sound hardware: a queue of announcements behind a
 * SpeechSink. The app's sink plays real sounds and speaks with the OS; tests use a fake.
 */

/** One thing to say: a short sound, then one sentence. */
data class Announcement(
    val id: String,
    /** The condition (needs_you, failed, landed, daemon_down, ...). */
    val kind: String,
    val sentence: String,
    val sound: Boolean = true,
    val speech: Boolean = true,
    val soundFamily: String? = null,
    /** The `mason://` page the alert is about, and a short title for its bar row (empty from an
     *  older daemon). A folded summary lists the parts it stood for. */
    val target: String = "",
    val title: String = "",
    val parts: List<SpokenPart> = emptyList(),
    /** The alert key behind it (`failed:12`); null when it is not an alert's announcement. */
    val alert: String? = null,
) {
    /** The daemon chooses the family. Local alerts and older daemons use the kind. */
    val family: String
        get() = soundFamily ?: when (kind) {
            "needs_you", "diagnosis", "recovery_handoff" -> "decision"
            "landed" -> "landed"
            "failed", "daemon_bug", "landing", "daemon_down", "credentials", "provider_outage", "stalled", "environment", "runtime", "definition",
            "disk", "blocked", "host_lost", "tracker", "provider_limit", "provider_overage", "provider_budget", "git_stuck", "numbers" -> "broke"
            else -> "info"
        }
}

/** One thing a folded summary stood for, and where it leads. */
data class SpokenPart(val title: String, val target: String)

/** What the notification bar shows for an announcement that was spoken or sounded (#2985). */
data class SpokenRow(
    /** `spoken:<announcement key>`. */
    val key: String,
    val kind: String,
    val title: String,
    val target: String,
    val parts: List<SpokenPart>,
    val alert: String?,
    /** It was only a sound, no speech. */
    val soundOnly: Boolean,
)

/**
 * What actually makes noise. Each call finishes by calling `then` exactly once, when the sound or
 * the sentence has ended; the queue never starts the next thing before that.
 */
interface SpeechSink {
    fun play(sound: String, volume: Double, then: () -> Unit)
    fun speak(sentence: String, voice: String, volume: Double, then: () -> Unit)
    /** Cut off whatever is playing (the user muted). */
    fun stop()
    /** The voices the OS offers, by name. */
    fun voices(): List<String>
}

/** Makes no noise and completes at once (the default until the app supplies a sink). */
class SilentSink : SpeechSink {
    override fun play(sound: String, volume: Double, then: () -> Unit) = then()
    override fun speak(sentence: String, voice: String, volume: Double, then: () -> Unit) = then()
    override fun stop() {}
    override fun voices(): List<String> = emptyList()
}

/** Which announcements are voiced, which sound each family uses, and which voice speaks. */
data class SpeechSettings(
    /** Conditions that make noise. Everything else stays visual. */
    val kinds: Set<String> = DEFAULT_KINDS,
    /** Sound name per family. */
    val sounds: Map<String, String> = DEFAULT_SOUNDS,
    /** An OS voice name; empty for the system default. */
    val voice: String = "",
    /** How loud announcements are, 0.0 to 1.0. */
    val volume: Double = 1.0,
) {
    fun sound(a: Announcement): String = sounds[a.family] ?: DEFAULT_SOUNDS[a.family] ?: "Tink"

    companion object {
        val DEFAULT_SOUNDS = mapOf("decision" to "Ping", "broke" to "Basso", "landed" to "Glass", "info" to "Tink")

        /** Kinds added after the first release. A saved list gains them once (see Announcer.load). */
        val ADDED_KINDS = setOf("disk", "environment", "blocked", "host_lost", "runtime", "definition", "tracker", "provider_limit", "provider_overage", "provider_budget")
        val DEFAULT_KINDS = setOf("needs_you", "failed", "landing", "daemon_down", "credentials", "provider_outage", "stalled", "landed", "review") + ADDED_KINDS
    }
}

/** How long the connection must be down before the monitor raises "daemon down" itself. */
const val DAEMON_DOWN_AFTER_MS = 15_000L
const val DAEMON_DOWN_SENTENCE = "MASON has lost its daemon; check that mason D is running."

class Announcer(
    /** What makes the noise. The app replaces the silent default with a real one. */
    var sink: SpeechSink = SilentSink(),
    /** Mute is the user's; the announcer only obeys it. It silences sound and speech and nothing else. */
    var isMuted: () -> Boolean = { false },
    private val prefs: Preferences? = null,
) {
    var settings by mutableStateOf(prefs?.let(::load) ?: SpeechSettings())
        private set
    private val queueItems = ArrayDeque<Announcement>()
    val queue: List<Announcement> @Synchronized get() = queueItems.toList()
    @get:Synchronized var speaking: Announcement? = null
        private set
    /** Set once the daemon has answered a claim: from then on its announcements are the sound,
     *  and the monitor's own chime for a newly waiting task would only double it. */
    var heardFromDaemon = false
        private set
    /** This monitor is the one that speaks right now. */
    var isSpeaker by mutableStateOf(false)
        private set
    /** The daemon's last word on whether an alert reaches the owner with no monitor open; null until it has said. */
    var reachesWithoutMonitor by mutableStateOf<Boolean?>(null)
        private set
    /** One line for the notifications settings page; null unless the daemon said no channel works. */
    val noChannelLine: String?
        get() = if (reachesWithoutMonitor == false) "No notification channel works with no monitor open: alerts are seen only in a monitor that is open." else null
    /** The local alert: the connection has been lost for DAEMON_DOWN_AFTER_MS. Shown as a banner
     *  whether or not anything is muted. */
    var daemonDown by mutableStateOf(false)
        private set
    private var lostSince: Long? = null
    private var holdUntilMs: Long? = null
    private var holdWhat = ""
    private val seen = mutableSetOf<String>()
    /** The bar rows for what was spoken, oldest first; a row stays until its alert clears. */
    var spokenRows by mutableStateOf<List<SpokenRow>>(emptyList())
        private set

    fun update(s: SpeechSettings) {
        settings = s
        prefs?.let { save(it, s) }
    }

    // ---- the queue ----

    /** Add to the end. Muted, or not a kind that speaks, it makes no noise (the visual alert does
     *  not come through here). The same id is voiced once. */
    @Synchronized
    fun enqueue(a: Announcement) {
        if (!seen.add(a.id)) return
        if (isMuted() || a.kind !in settings.kinds) return
        queueItems.addLast(a)
        addSpokenRow(a)
        pump()
    }

    /** Every announcement that speaks or sounds also becomes a bar row that opens its target. */
    private fun addSpokenRow(a: Announcement) {
        if (!a.speech && !a.sound) return
        val key = "spoken:${a.id}"
        if (spokenRows.any { it.key == key }) return
        spokenRows = spokenRows + SpokenRow(
            key, a.kind, a.title.ifEmpty { a.sentence }, a.target.ifEmpty { "mason://health" }, a.parts, a.alert, !a.speech,
        )
    }

    private fun pump() {
        if (speaking != null || queueItems.isEmpty()) return
        val a = queueItems.removeFirst()
        speaking = a
        val speakIt = {
            if (!a.speech || a.sentence.isEmpty()) finish(a)
            else sink.speak(a.sentence, settings.voice, settings.volume) { finish(a) }
        }
        if (a.sound) sink.play(settings.sound(a), settings.volume) { speakIt() } else speakIt()
    }

    @Synchronized
    private fun finish(a: Announcement) {
        if (speaking != a) return
        speaking = null
        pump()
    }

    /** The Test button: say "test" now, in the chosen voice and volume. Outside the queue, so it
     *  speaks even when muted and leaves the queue, `speaking` and `seen` alone. */
    fun test() {
        sink.stop()
        val s = settings
        sink.speak("test", s.voice, s.volume) {}
    }

    /** The user muted: stop what is playing and forget what was waiting. */
    @Synchronized
    fun silence() {
        queueItems.clear()
        if (speaking != null) sink.stop()
        speaking = null
    }

    // ---- the daemon's announcements ----

    fun claimBody(client: String): String =
        JSONObject().put("client", client).put("muted", isMuted()).toString()

    /** The daemon's answer to a claim: whether this monitor speaks, and what to say, in order. */
    @Synchronized
    fun handleClaim(json: String) {
        val v = try { JSONObject(json) } catch (_: Exception) { return }
        heardFromDaemon = true
        isSpeaker = v.optBoolean("speaker", false)
        reachesWithoutMonitor = if (v.has("reaches_without_monitor")) v.optBoolean("reaches_without_monitor") else null
        if (!isSpeaker) return
        // The alerts that still hold: a row whose alert is not listed is gone.
        v.optJSONArray("live_alerts")?.let { arr ->
            val live = (0 until arr.length()).map { arr.getString(it) }.toSet()
            val kept = spokenRows.filter { r -> r.alert?.let { it in live } ?: true }
            if (kept.size != spokenRows.size) spokenRows = kept
        }
        val list = v.optJSONArray("announcements") ?: return
        for (i in 0 until list.length()) {
            val x = list.getJSONObject(i)
            enqueue(
                Announcement(
                    id = x.optString("key", x.opt("id")?.toString() ?: ""),
                    kind = x.optString("kind", "info"),
                    sentence = x.optString("sentence", ""),
                    sound = x.optBoolean("sound", true),
                    speech = x.optBoolean("speech", true),
                    soundFamily = x.opt("sound_name") as? String,
                    target = x.optString("target", ""),
                    title = x.optString("title", ""),
                    parts = x.optJSONArray("parts")?.let { ps ->
                        (0 until ps.length()).map { SpokenPart(ps.getJSONObject(it).optString("title", ""), ps.getJSONObject(it).optString("target", "")) }
                    } ?: emptyList(),
                    alert = x.opt("alert") as? String,
                ),
            )
        }
    }

    // ---- the lost connection ----

    /** A planned restart is awaited: no "daemon down" before `untilMs`, and then it says `what` instead (null lifts it). */
    @Synchronized
    fun holdDaemonDown(untilMs: Long?, what: String) { holdUntilMs = untilMs; holdWhat = what }

    /** The connection went down (call on each failed attempt; only the first sets the clock). */
    @Synchronized
    fun connectionLost(nowMs: Long) { if (lostSince == null) lostSince = nowMs }

    /** The connection is back: the alert clears, and a later loss is a new one. */
    @Synchronized
    fun connectionRestored() {
        lostSince = null
        daemonDown = false
        seen.removeAll { it.startsWith("daemon_down:") }
    }

    /** Look at the clock: after DAEMON_DOWN_AFTER_MS of failed reconnects, raise "daemon down" once. */
    @Synchronized
    fun check(nowMs: Long) {
        val t = lostSince ?: return
        if (daemonDown || nowMs - t < DAEMON_DOWN_AFTER_MS) return
        val hold = holdUntilMs
        if (hold != null && nowMs < hold) return
        daemonDown = true
        enqueue(Announcement("daemon_down:$t", "daemon_down", if (hold == null) DAEMON_DOWN_SENTENCE else "mason D $holdWhat."))
    }

    // ---- settings ----

    fun availableVoices(): List<String> = sink.voices()

    /** The system voices once loaded; null until then. */
    var voices by mutableStateOf<List<String>?>(null)
        private set
    private val voicesRequested = java.util.concurrent.atomic.AtomicBoolean(false)

    /** Ask the sink for its voices on [background], once; later calls do nothing. */
    fun loadVoices(background: java.util.concurrent.Executor) {
        if (!voicesRequested.compareAndSet(false, true)) return
        background.execute { voices = runCatching { sink.voices() }.getOrDefault(emptyList()) }
    }

    private fun load(p: Preferences): SpeechSettings {
        val d = SpeechSettings()
        var kinds = p.string("speech.kinds")?.split(",")?.filter { it.isNotEmpty() }?.toSet() ?: d.kinds
        // A saved list gains the added kinds once; an untick afterwards sticks.
        if (p.string("speech.kinds") != null && p.string("speech.kinds.added") == null) {
            kinds = kinds + SpeechSettings.ADDED_KINDS
            p.setString("speech.kinds", kinds.sorted().joinToString(","))
        }
        p.setString("speech.kinds.added", "1")
        val legacySounds = p.string("speech.sound.landed") == null
        val sounds = d.sounds.mapValues { (family, default) ->
            val saved = p.string("speech.sound.$family")
            // Older settings also saved the previous decision default when any preference changed.
            if (legacySounds && family == "decision" && saved == "Glass") default else saved ?: default
        }
        val volume = p.string("speech.volume")?.toDoubleOrNull()?.takeIf { it.isFinite() }?.coerceIn(0.0, 1.0) ?: 1.0
        return SpeechSettings(kinds, sounds, p.string("speech.voice") ?: "", volume)
    }

    private fun save(p: Preferences, s: SpeechSettings) {
        p.setString("speech.kinds", s.kinds.sorted().joinToString(","))
        p.setString("speech.voice", s.voice)
        p.setString("speech.volume", s.volume.toString())
        s.sounds.forEach { (f, n) -> p.setString("speech.sound.$f", n) }
    }
}
