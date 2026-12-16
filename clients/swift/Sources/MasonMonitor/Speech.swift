// SPDX-License-Identifier: GPL-3.0-or-later

import AVFoundation
import AppKit
import MonitorCore

/// Plays the named system sound, then speaks with an OS voice. Each call finishes when the sound
/// or the sentence has ended, which is what keeps announcements from overlapping.
@MainActor
final class SystemSink: NSObject, SpeechSink, NSSoundDelegate, AVSpeechSynthesizerDelegate {
    private let synth = AVSpeechSynthesizer()
    private let osVoices = VoiceList<AVSpeechSynthesisVoice> {
        AVSpeechSynthesisVoice.speechVoices().map { ($0.name, $0) }
    }
    private var sounds: [String: Task<NSSound?, Never>] = [:]
    private var pendingPlay: Task<Void, Never>?
    private var sound: NSSound?
    private var soundDone: (() -> Void)?
    private var speechDone: (() -> Void)?

    override init() {
        super.init()
        synth.delegate = self
    }

    /// Share in-flight loads as well as completed sounds. Only the lookup runs off main.
    private func loadedSound(_ name: String) async -> NSSound? {
        if let cached = sounds[name] { return await cached.value }
        let load = Task.detached(priority: .userInitiated) { NSSound(named: NSSound.Name(name)) }
        sounds[name] = load
        return await load.value
    }

    func chime() {
        Task {
            if let s = await loadedSound("Glass") { s.play() } else { NSSound.beep() }
        }
    }

    func play(sound name: String, volume: Double, then: @escaping () -> Void) {
        pendingPlay?.cancel()
        pendingPlay = Task {
            let loaded = await loadedSound(name)
            guard !Task.isCancelled else { return }
            pendingPlay = nil
            guard let s = loaded else { NSSound.beep(); return then() }
            sound = s
            s.volume = Float(volume)
            soundDone = then
            s.delegate = self
            if !s.play() { soundDone = nil; then() }
        }
    }

    nonisolated func sound(_ sound: NSSound, didFinishPlaying: Bool) {
        Task { @MainActor in
            let f = self.soundDone
            self.soundDone = nil
            f?()
        }
    }

    func speak(_ sentence: String, voice: String, volume: Double, then: @escaping () -> Void) {
        let u = AVSpeechUtterance(string: sentence)
        u.volume = Float(volume)
        if !voice.isEmpty {
            u.voice = osVoices.named(voice)
        }
        speechDone = then
        synth.speak(u)
    }

    nonisolated func speechSynthesizer(_ s: AVSpeechSynthesizer, didFinish u: AVSpeechUtterance) {
        Task { @MainActor in
            let f = self.speechDone
            self.speechDone = nil
            f?()
        }
    }

    nonisolated func speechSynthesizer(_ s: AVSpeechSynthesizer, didCancel u: AVSpeechUtterance) {
        Task { @MainActor in self.speechDone = nil }
    }

    func stop() {
        pendingPlay?.cancel()
        pendingPlay = nil
        sound?.stop()
        soundDone = nil
        synth.stopSpeaking(at: .immediate)
        speechDone = nil
    }

    func voices() -> [String] { osVoices.names }
}
