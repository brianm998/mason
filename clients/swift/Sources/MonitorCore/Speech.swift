// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// Sound and speech (Part 19), without any sound hardware: a queue of announcements behind a
/// `SpeechSink`. The app's sink plays real sounds and speaks with the OS; tests use a fake.

/// One thing to say: a short sound, then one sentence.
public struct Announcement: Equatable, Sendable {
    public var id: String
    /// The condition (`needs_you`, `failed`, `landed`, `daemon_down`, ...).
    public var kind: String
    public var sentence: String
    public var sound: Bool
    public var speech: Bool
    public var soundFamily: String?
    /// The `mason://` page the alert is about, and a short title for its bar row (empty from an
    /// older daemon). A folded summary lists the parts it stood for.
    public var target: String = ""
    public var title: String = ""
    public var parts: [SpokenPart] = []
    /// The alert key behind it (`failed:12`), nil when it is not an alert's announcement.
    public var alert: String?

    public init(id: String, kind: String, sentence: String, sound: Bool = true, speech: Bool = true, soundFamily: String? = nil,
                target: String = "", title: String = "", parts: [SpokenPart] = [], alert: String? = nil) {
        self.target = target
        self.title = title
        self.parts = parts
        self.alert = alert
        self.id = id
        self.kind = kind
        self.sentence = sentence
        self.sound = sound
        self.speech = speech
        self.soundFamily = soundFamily
    }

    /// The daemon chooses the family. Local alerts and older daemons use the kind.
    public var family: String {
        if let soundFamily { return soundFamily }
        switch kind {
        case "needs_you", "diagnosis", "recovery_handoff": return "decision"
        case "landed": return "landed"
        case "failed", "daemon_bug", "landing", "daemon_down", "credentials", "provider_outage", "stalled", "environment", "runtime", "definition",
             "disk", "blocked", "host_lost", "tracker", "provider_limit", "provider_overage", "provider_budget", "git_stuck", "numbers":
            return "broke"
        default: return "info"
        }
    }
}

/// What actually makes noise. Each call finishes by calling `then` exactly once, when the sound or
/// the sentence has ended; the queue never starts the next thing before that.
@MainActor
public protocol SpeechSink: AnyObject {
    func play(sound: String, volume: Double, then: @escaping () -> Void)
    func speak(_ sentence: String, voice: String, volume: Double, then: @escaping () -> Void)
    /// Cut off whatever is playing (the user muted).
    func stop()
    /// The voices the OS offers, by name.
    func voices() -> [String]
}

/// Which announcements are voiced, which sound each family uses, and which voice speaks.
public struct SpeechSettings: Equatable, Sendable {
    /// Conditions that make noise. Everything else stays visual.
    public var kinds: Set<String>
    /// Sound name per family.
    public var sounds: [String: String]
    /// An OS voice name; empty for the system default.
    public var voice: String
    /// How loud announcements are, 0...1.
    public var volume: Double

    /// Kinds added after the first release. A saved list gains them once (see `Announcer.load`).
    public static let addedKinds: Set<String> = [
        "disk", "environment", "blocked", "host_lost", "runtime", "definition", "tracker", "provider_limit", "provider_overage", "provider_budget",
    ]

    public static let defaultKinds: Set<String> = Set([
        "needs_you", "failed", "landing", "daemon_down", "credentials", "provider_outage", "stalled", "landed", "review",
    ]).union(addedKinds)

    public static let defaultSounds = ["decision": "Ping", "broke": "Basso", "landed": "Glass", "info": "Tink"]

    public init(kinds: Set<String> = SpeechSettings.defaultKinds, sounds: [String: String]? = nil, voice: String = "", volume: Double = 1.0) {
        self.kinds = kinds
        self.sounds = Self.defaultSounds.merging(sounds ?? [:]) { _, saved in saved }
        self.voice = voice
        self.volume = volume
    }

    public func sound(for a: Announcement) -> String { sounds[a.family] ?? Self.defaultSounds[a.family] ?? "Tink" }
}

/// How long the connection must be down before the monitor raises "daemon down" itself.
public let daemonDownAfter: TimeInterval = 15

public let daemonDownSentence = "MASON has lost its daemon; check that mason D is running."

public struct SpokenPart: Equatable, Sendable {
    public var title: String
    public var target: String
    public init(title: String, target: String) { self.title = title; self.target = target }
}

/// What the notification bar shows for an announcement that was spoken or sounded (#2985).
public struct SpokenRow: Equatable, Sendable {
    /// `spoken:<announcement key>`.
    public var key: String
    public var kind: String
    public var title: String
    public var target: String
    public var parts: [SpokenPart]
    public var alert: String?
    public var at: Date
    /// It was only a sound, no speech.
    public var soundOnly: Bool
}

@MainActor
public final class Announcer {
    /// What makes the noise. The app replaces the silent default with a real one.
    public var sink: SpeechSink { didSet { voiceCache = nil } }
    public var settings: SpeechSettings { didSet { save() } }
    /// Mute is the user's; the announcer only obeys it. It silences sound and speech and nothing else.
    public var isMuted: () -> Bool
    public private(set) var queue: [Announcement] = []
    public private(set) var speaking: Announcement?
    /// Set once the daemon has answered a claim: from then on its announcements are the sound,
    /// and the monitor's own chime for a newly waiting task would only double it.
    public private(set) var heardFromDaemon = false
    /// This monitor is the one that speaks right now.
    public private(set) var isSpeaker = false
    /// The daemon's last word on whether an alert reaches the owner with no monitor open;
    /// nil until it has said.
    public private(set) var reachesWithoutMonitor: Bool?
    /// One line for the notifications settings page; nil unless the daemon said no channel works.
    public var noChannelLine: String? {
        reachesWithoutMonitor == false ? "No notification channel works with no monitor open: alerts are seen only in a monitor that is open." : nil
    }
    /// The local alert: the connection has been lost for `daemonDownAfter`. Shown as a banner
    /// whether or not anything is muted.
    public private(set) var daemonDown = false
    private var lostSince: Date?
    /// The bar rows for what was spoken, oldest first; a row stays until its alert clears.
    public private(set) var spokenRows: [SpokenRow] = []
    /// Called when `spokenRows` changes.
    public var onSpokenChange: (() -> Void)?
    private var holdUntil: Date?
    private var holdWhat = ""
    private var seen: Set<String> = []
    private var prefs: Preferences?

    public init(sink: SpeechSink, isMuted: @escaping () -> Bool = { false }, preferences: Preferences? = nil) {
        self.sink = sink
        self.isMuted = isMuted
        self.prefs = preferences
        settings = SpeechSettings()
        if let p = preferences { settings = Announcer.load(p) }
    }

    // MARK: the queue

    /// Add to the end. Muted, or not a kind that speaks, it makes no noise (and costs nothing:
    /// the visual alert does not come through here). The same id is voiced once.
    public func enqueue(_ a: Announcement) {
        guard !seen.contains(a.id) else { return }
        seen.insert(a.id)
        guard !isMuted(), settings.kinds.contains(a.kind) else { return }
        queue.append(a)
        addSpokenRow(a)
        pump()
    }

    /// Every announcement that speaks or sounds also becomes a bar row that opens its target.
    private func addSpokenRow(_ a: Announcement) {
        guard a.speech || a.sound else { return }
        let key = "spoken:\(a.id)"
        guard !spokenRows.contains(where: { $0.key == key }) else { return }
        spokenRows.append(SpokenRow(
            key: key, kind: a.kind, title: a.title.isEmpty ? a.sentence : a.title,
            target: a.target.isEmpty ? "mason://health" : a.target, parts: a.parts, alert: a.alert,
            at: Date(), soundOnly: !a.speech))
        onSpokenChange?()
    }

    /// The daemon's live alert keys: a row whose alert is no longer among them is gone.
    func dropCleared(live: Set<String>) {
        let before = spokenRows.count
        spokenRows.removeAll { r in r.alert.map { !live.contains($0) } ?? false }
        if spokenRows.count != before { onSpokenChange?() }
    }

    private func pump() {
        guard speaking == nil, !queue.isEmpty else { return }
        let a = queue.removeFirst()
        speaking = a
        let speakIt = { [weak self] in
            guard let self else { return }
            guard a.speech, !a.sentence.isEmpty else { return self.finish(a) }
            self.sink.speak(a.sentence, voice: self.settings.voice, volume: self.settings.volume) { [weak self] in self?.finish(a) }
        }
        if a.sound {
            sink.play(sound: settings.sound(for: a), volume: settings.volume) { speakIt() }
        } else {
            speakIt()
        }
    }

    private func finish(_ a: Announcement) {
        guard speaking == a else { return }
        speaking = nil
        pump()
    }

    /// The Test button: say "test" now, in the chosen voice and volume. Outside the queue, so it
    /// speaks even when muted and leaves the queue, `speaking` and the seen ids alone.
    public func test() {
        sink.stop()
        sink.speak("test", voice: settings.voice, volume: settings.volume) {}
    }

    /// The user muted: stop what is playing and forget what was waiting.
    public func silence() {
        queue.removeAll()
        if speaking != nil { sink.stop() }
        speaking = nil
    }

    // MARK: the daemon's announcements

    /// The body of `POST /announce/claim` for this monitor.
    public func claimBody(client: String) -> String {
        "{\"client\":\"\(client)\",\"muted\":\(isMuted())}"
    }

    /// The daemon's answer to a claim: whether this monitor speaks, and what to say, in order.
    public func handle(claim json: String) {
        guard let data = json.data(using: .utf8),
              let v = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else { return }
        heardFromDaemon = true
        isSpeaker = (v["speaker"] as? Bool) ?? false
        reachesWithoutMonitor = v["reaches_without_monitor"] as? Bool
        guard isSpeaker else { return }
        if let live = v["live_alerts"] as? [String] { dropCleared(live: Set(live)) }
        for x in (v["announcements"] as? [[String: Any]]) ?? [] {
            let id = (x["key"] as? String) ?? String(describing: x["id"] ?? "")
            enqueue(Announcement(
                id: id,
                kind: (x["kind"] as? String) ?? "info",
                sentence: (x["sentence"] as? String) ?? "",
                sound: (x["sound"] as? Bool) ?? true,
                speech: (x["speech"] as? Bool) ?? true,
                soundFamily: x["sound_name"] as? String,
                target: (x["target"] as? String) ?? "",
                title: (x["title"] as? String) ?? "",
                parts: ((x["parts"] as? [[String: Any]]) ?? []).map {
                    SpokenPart(title: ($0["title"] as? String) ?? "", target: ($0["target"] as? String) ?? "")
                },
                alert: x["alert"] as? String
            ))
        }
    }

    // MARK: the lost connection

    /// A planned restart is awaited: no "daemon down" before `until`, and then it says `what`
    /// instead (`holdDaemonDown(until: nil, ...)` lifts it).
    public func holdDaemonDown(until: Date?, what: String) {
        holdUntil = until
        holdWhat = what
    }

    /// The connection went down (call on each failed attempt; only the first sets the clock).
    public func connectionLost(at now: Date) {
        if lostSince == nil { lostSince = now }
    }

    /// The connection is back: the alert clears, and a later loss is a new one.
    public func connectionRestored() {
        lostSince = nil
        daemonDown = false
        seen = seen.filter { !$0.hasPrefix("daemon_down:") }
    }

    /// Look at the clock: after `daemonDownAfter` of failed reconnects, raise "daemon down" once.
    public func check(now: Date) {
        guard let t = lostSince, !daemonDown, now.timeIntervalSince(t) >= daemonDownAfter else { return }
        if let h = holdUntil, now < h { return }
        daemonDown = true
        let sentence = holdUntil == nil ? daemonDownSentence : "mason D \(holdWhat)."
        enqueue(Announcement(id: "daemon_down:\(t.timeIntervalSince1970)", kind: "daemon_down", sentence: sentence))
    }

    // MARK: settings

    static let kindsKey = "speech.kinds"
    /// Set once a saved list has been given `addedKinds`; after that an untick sticks.
    static let kindsMigratedKey = "speech.kinds.added"
    static let voiceKey = "speech.voice"
    static let volumeKey = "speech.volume"
    static func soundKey(_ f: String) -> String { "speech.sound.\(f)" }

    static func load(_ p: Preferences) -> SpeechSettings {
        var s = SpeechSettings()
        if let k = p.string(kindsKey) {
            s.kinds = Set(k.split(separator: ",").map(String.init))
            if p.string(kindsMigratedKey) == nil {
                s.kinds.formUnion(SpeechSettings.addedKinds)
                p.setString(s.kinds.sorted().joined(separator: ","), for: kindsKey)
            }
        }
        p.setString("1", for: kindsMigratedKey)
        s.voice = p.string(voiceKey) ?? ""
        if let v = p.string(volumeKey).flatMap(Double.init), v.isFinite { s.volume = min(1, max(0, v)) }
        for f in SpeechSettings.defaultSounds.keys {
            if let n = p.string(soundKey(f)) { s.sounds[f] = n }
        }
        // Older settings also saved the previous decision default when any preference changed.
        if p.string(soundKey("landed")) == nil, s.sounds["decision"] == "Glass" {
            s.sounds["decision"] = SpeechSettings.defaultSounds["decision"]
        }
        return s
    }

    private func save() {
        guard let p = prefs else { return }
        p.setString(settings.kinds.sorted().joined(separator: ","), for: Announcer.kindsKey)
        p.setString(settings.voice, for: Announcer.voiceKey)
        p.setString(String(settings.volume), for: Announcer.volumeKey)
        for (f, n) in settings.sounds { p.setString(n, for: Announcer.soundKey(f)) }
    }

    /// The OS voices, for the settings list.
    /// The list is asked of the OS once and kept: the voice picker reads it on every redraw.
    public func availableVoices() -> [String] {
        if let v = voiceCache { return v }
        let v = sink.voices()
        // An empty list can mean the observable OS list is still loading.
        if !v.isEmpty { voiceCache = v }
        return v
    }
    private var voiceCache: [String]?
}

/// A sink that makes no noise and completes at once (the default until the app supplies one).
@MainActor
public final class SilentSink: SpeechSink {
    public init() {}
    public func play(sound: String, volume: Double, then: @escaping () -> Void) { then() }
    public func speak(_ sentence: String, voice: String, volume: Double, then: @escaping () -> Void) { then() }
    public func stop() {}
    public func voices() -> [String] { [] }
}
