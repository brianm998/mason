// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest

@testable import MonitorCore

/// Records what it is asked to do and finishes only when the test says so, so a test can see
/// that the next thing waits for the last.
@MainActor
final class FakeSink: SpeechSink {
    var log: [String] = []
    var pending: [() -> Void] = []
    var stopped = 0
    /// The volume of each play/speak call, in order.
    var volumes: [Double] = []
    func play(sound: String, volume: Double, then: @escaping () -> Void) {
        log.append("sound:\(sound)")
        volumes.append(volume)
        pending.append(then)
    }
    func speak(_ sentence: String, voice: String, volume: Double, then: @escaping () -> Void) {
        log.append("say:\(sentence)|\(voice)")
        volumes.append(volume)
        pending.append(then)
    }
    func stop() { stopped += 1; pending.removeAll() }
    var voiceQueries = 0
    var voiceList: VoiceList<Int>?
    func voices() -> [String] { voiceQueries += 1; return voiceList?.names ?? ["Samantha", "Daniel"] }
    /// The current sound or sentence ends.
    func finish() { let f = pending.removeFirst(); f() }
}

@MainActor
final class SpeechTests: XCTestCase {
    func testLandingSoundUsesDefaultWhenMissingFromSavedSettings() {
        let prefs = MemoryPreferences()
        prefs.setString("Glass", for: "speech.sound.decision")
        XCTAssertEqual(Announcer(sink: FakeSink(), preferences: prefs).settings.sounds["decision"], "Ping")
        prefs.setString("Hero", for: "speech.sound.decision")
        let sink = FakeSink()
        let a = Announcer(sink: sink, preferences: prefs)
        XCTAssertEqual(SpeechSettings().sounds["decision"], "Ping")
        XCTAssertEqual(SpeechSettings().sounds["landed"], "Glass")
        XCTAssertEqual(a.settings.sounds["decision"], "Hero")
        XCTAssertEqual(a.settings.sounds["landed"], "Glass")

        a.handle(claim: """
        {"speaker":true,"announcements":[{"key":"summary:1","kind":"landed","sound_name":"broke","sentence":"One task failed."}]}
        """)
        XCTAssertEqual(sink.log, ["sound:Basso"])
        sink.finish()
        XCTAssertEqual(sink.log.last, "say:One task failed.|")
        a.enqueue(Announcement(id: "landed:1", kind: "landed", sentence: "It landed."))
        sink.finish()
        XCTAssertEqual(sink.log.last, "sound:Glass")
    }

    func testVoiceLookupAndPickerBeforeAndAfterBackgroundFetch() async {
        let list = VoiceList<Int> {
            XCTAssertFalse(Thread.isMainThread)
            return [("Samantha", 1), ("Daniel", 2), ("Samantha", 3)]
        }
        let sink = FakeSink()
        sink.voiceList = list
        let a = announcer(sink)
        // Publication is on this actor, so it cannot race the checks before the await.
        XCTAssertNil(list.named("Samantha"))
        XCTAssertEqual(a.availableVoices(), [])
        await list.loading?.value
        XCTAssertEqual(list.named("Samantha"), 1)
        XCTAssertNil(list.named("unknown"))
        XCTAssertEqual(a.availableVoices(), ["Daniel", "Samantha"])
    }

    func testTheVoiceListIsAskedOfTheSinkOnce() {
        let sink = FakeSink()
        let a = Announcer(sink: sink, preferences: nil)
        for _ in 0..<10 { XCTAssertEqual(a.availableVoices(), ["Samantha", "Daniel"]) }
        XCTAssertEqual(sink.voiceQueries, 1)
    }

    /// The Xcode app targets (macos/, ios/) compile outside this package, so a `package` symbol
    /// in a library builds with SwiftPM and fails in the TestFlight build: declare it `public`.
    func testNoLibrarySymbolIsLimitedToThePackage() throws {
        let sources = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appendingPathComponent("../../Sources").standardized
        let declaration = try NSRegularExpression(pattern: #"^\s*(@\S+\s+)*package(\(set\))?\s"#)
        var read = 0
        var found: [String] = []
        for case let file as URL in FileManager.default.enumerator(at: sources, includingPropertiesForKeys: nil)!
        where file.pathExtension == "swift" {
            read += 1
            for (n, line) in try String(contentsOf: file, encoding: .utf8).components(separatedBy: "\n").enumerated()
            where declaration.firstMatch(in: line, range: NSRange(line.startIndex..., in: line)) != nil {
                found.append("\(file.lastPathComponent):\(n + 1)")
            }
        }
        XCTAssertGreaterThan(read, 10)
        XCTAssertEqual(found, [])
    }

    func announcer(_ sink: FakeSink, muted: @escaping () -> Bool = { false }) -> Announcer {
        Announcer(sink: sink, isMuted: muted, preferences: MemoryPreferences())
    }

    func ann(_ id: String, _ kind: String, _ s: String) -> Announcement {
        Announcement(id: id, kind: kind, sentence: s)
    }

    func testTwoAnnouncementsQueueAndNeverOverlap() {
        let sink = FakeSink()
        let a = announcer(sink)
        a.enqueue(ann("1", "needs_you", "Web API 204 needs a decision on token format."))
        a.enqueue(ann("2", "failed", "Task 7 failed."))
        // Only the first sound has started; the second announcement waits.
        XCTAssertEqual(sink.log, ["sound:Ping"])
        XCTAssertEqual(a.queue.count, 1)
        sink.finish()
        XCTAssertEqual(sink.log, ["sound:Ping", "say:Web API 204 needs a decision on token format.|"])
        sink.finish()  // the sentence ends; now the second begins, with its own sound
        XCTAssertEqual(sink.log.last, "sound:Basso")
        sink.finish()
        XCTAssertEqual(sink.log.last, "say:Task 7 failed.|")
        sink.finish()
        XCTAssertNil(a.speaking)
        XCTAssertTrue(a.queue.isEmpty)
    }

    func testVolumeDefaultsToFullSavesAndClamps() {
        XCTAssertEqual(SpeechSettings().volume, 1.0)
        let prefs = MemoryPreferences()
        let a = Announcer(sink: FakeSink(), preferences: prefs)
        XCTAssertEqual(a.settings.volume, 1.0)
        a.settings.volume = 0.4
        XCTAssertEqual(Announcer(sink: FakeSink(), preferences: prefs).settings.volume, 0.4)
        prefs.setString("7", for: "speech.volume")
        XCTAssertEqual(Announcer(sink: FakeSink(), preferences: prefs).settings.volume, 1.0)
        prefs.setString("-2", for: "speech.volume")
        XCTAssertEqual(Announcer(sink: FakeSink(), preferences: prefs).settings.volume, 0.0)
        prefs.setString("loud", for: "speech.volume")
        XCTAssertEqual(Announcer(sink: FakeSink(), preferences: prefs).settings.volume, 1.0)
    }

    func testAnAnnouncementUsesTheChosenVolumeForSoundAndSentence() {
        let sink = FakeSink()
        let a = announcer(sink)
        a.settings.volume = 0.3
        a.enqueue(ann("1", "failed", "Task 7 failed."))
        sink.finish()
        XCTAssertEqual(sink.volumes, [0.3, 0.3])
    }

    func testTestSpeaksTestEvenMutedAndLeavesTheQueueAlone() {
        let sink = FakeSink()
        var muted = true
        let a = announcer(sink, muted: { muted })
        a.settings.voice = "Daniel"
        a.settings.volume = 0.5
        a.test()
        XCTAssertEqual(sink.log, ["say:test|Daniel"])
        XCTAssertEqual(sink.volumes, [0.5])
        XCTAssertEqual(sink.stopped, 1)
        XCTAssertNil(a.speaking)
        XCTAssertTrue(a.queue.isEmpty)
        muted = false
        a.enqueue(ann("1", "failed", "Task 7 failed."))
        XCTAssertEqual(sink.log.last, "sound:Basso")
        XCTAssertEqual(a.speaking?.id, "1")
    }

    func testDecisionAndBrokeSoundDifferent() {
        let s = SpeechSettings()
        XCTAssertNotEqual(s.sound(for: ann("a", "needs_you", "x")), s.sound(for: ann("b", "failed", "x")))
    }

    func testTheSameAnnouncementIsVoicedOnce() {
        let sink = FakeSink()
        let a = announcer(sink)
        a.enqueue(ann("1", "failed", "Task 7 failed."))
        a.enqueue(ann("1", "failed", "Task 7 failed."))
        XCTAssertEqual(a.queue.count, 0)
        sink.finish(); sink.finish()
        XCTAssertEqual(sink.log.count, 2)
    }

    func testMutingSilencesSoundAndSpeech() {
        let sink = FakeSink()
        var muted = false
        let a = announcer(sink, muted: { muted })
        a.enqueue(ann("1", "needs_you", "One."))
        a.enqueue(ann("2", "needs_you", "Two."))
        muted = true
        a.silence()
        XCTAssertEqual(sink.stopped, 1)
        XCTAssertTrue(a.queue.isEmpty)
        a.enqueue(ann("3", "failed", "Three."))
        XCTAssertTrue(a.queue.isEmpty)
        XCTAssertEqual(sink.log, ["sound:Ping"], "nothing new started while muted")
    }

    func testMutingLeavesTheVisualAlerts() {
        let m = MonitorModel()
        var h = HeaderView()
        h.attention = 2
        h.status = "2 need you"
        m.header = h
        m.connected = true
        var ban = false
        m.muted = true
        ban = m.attention == 2 && m.header?.status == "2 need you"
        XCTAssertTrue(ban, "the attention indicator and status are drawn from the views, not from the sound")
        // And the lost connection is still raised while muted.
        let t0 = Date()
        m.disconnected(now: t0)
        m.pulse(now: t0.addingTimeInterval(16))
        XCTAssertTrue(m.announcer.daemonDown)
    }

    func testUnlistedKindsStayVisualOnly() {
        let sink = FakeSink()
        let a = announcer(sink)
        a.settings.kinds.remove("landed")
        a.enqueue(ann("1", "landed", "Task 7 landed."))
        XCTAssertTrue(sink.log.isEmpty)
    }

    func testTheDefaultsSpeakDisk() {
        let sink = FakeSink()
        let a = announcer(sink)
        a.enqueue(ann("1", "disk", "Disk nearly full."))
        XCTAssertEqual(sink.log, ["sound:Basso"])
    }

    func testASavedListGainsTheNewKindsOnceAndALaterUntickStays() {
        let prefs = MemoryPreferences()
        prefs.setString("failed,landed,needs_you", for: "speech.kinds")
        let sink = FakeSink()
        let a = Announcer(sink: sink, preferences: prefs)
        XCTAssertTrue(a.settings.kinds.contains("disk"))
        XCTAssertTrue(a.settings.kinds.contains("provider_budget"))
        XCTAssertFalse(a.settings.kinds.contains("credentials"), "only the new kinds are added")
        a.settings.kinds.remove("disk")
        let again = Announcer(sink: sink, preferences: prefs)
        XCTAssertFalse(again.settings.kinds.contains("disk"))
        XCTAssertTrue(again.settings.kinds.contains("tracker"))
    }

    func testVoiceAndSoundsAreConfigurableAndRemembered() {
        let prefs = MemoryPreferences()
        let sink = FakeSink()
        let a = Announcer(sink: sink, preferences: prefs)
        XCTAssertEqual(a.availableVoices(), ["Samantha", "Daniel"])
        a.settings.voice = "Daniel"
        a.settings.sounds["decision"] = "Hero"
        a.enqueue(ann("1", "needs_you", "Hello."))
        sink.finish()
        XCTAssertEqual(sink.log, ["sound:Hero", "say:Hello.|Daniel"])
        let again = Announcer(sink: sink, preferences: prefs)
        XCTAssertEqual(again.settings.voice, "Daniel")
        XCTAssertEqual(again.settings.sounds["decision"], "Hero")
    }

    func testDaemonDownSentenceIsSpokenAsMasonD() {
        XCTAssertTrue(daemonDownSentence.contains("mason D"))
        XCTAssertFalse(daemonDownSentence.contains("masond"))
    }

    func testDaemonDownIsRaisedAfterFifteenSecondsOnceAndRearms() {
        let sink = FakeSink()
        let a = announcer(sink)
        let t0 = Date()
        a.connectionLost(at: t0)
        a.check(now: t0.addingTimeInterval(14))
        XCTAssertFalse(a.daemonDown)
        a.check(now: t0.addingTimeInterval(15))
        XCTAssertTrue(a.daemonDown)
        XCTAssertEqual(sink.log, ["sound:Basso"])
        sink.finish()
        XCTAssertEqual(sink.log.last, "say:\(daemonDownSentence)|")
        sink.finish()
        a.check(now: t0.addingTimeInterval(60))
        XCTAssertEqual(sink.log.count, 2, "once")
        a.connectionRestored()
        XCTAssertFalse(a.daemonDown)
        a.connectionLost(at: t0.addingTimeInterval(100))
        a.check(now: t0.addingTimeInterval(120))
        XCTAssertTrue(a.daemonDown)
        XCTAssertEqual(sink.log.count, 3)
    }

    func testTheNoChannelLineAppearsOnlyWhenTheDaemonSaysNoChannelWorks() {
        let a = announcer(FakeSink())
        XCTAssertNil(a.noChannelLine)
        a.handle(claim: "{\"speaker\":false,\"reaches_without_monitor\":true,\"announcements\":[]}")
        XCTAssertNil(a.noChannelLine)
        a.handle(claim: "{\"speaker\":false,\"reaches_without_monitor\":false,\"announcements\":[]}")
        XCTAssertNotNil(a.noChannelLine)
        a.handle(claim: "{\"speaker\":false,\"announcements\":[]}")
        XCTAssertNil(a.noChannelLine)
    }

    func testOnlyTheSpeakerQueuesWhatTheDaemonSends() {
        let sink = FakeSink()
        let a = announcer(sink)
        let body = """
        {"speaker":false,"announcements":[{"key":"x","kind":"failed","sentence":"No."}]}
        """
        a.handle(claim: body)
        XCTAssertFalse(a.isSpeaker)
        XCTAssertTrue(sink.log.isEmpty)
        let mine = """
        {"speaker":true,"announcements":[
          {"key":"a","kind":"needs_you","sentence":"First.","sound":true,"speech":true},
          {"key":"b","kind":"failed","sentence":"Second.","sound":true,"speech":true}]}
        """
        a.handle(claim: mine)
        XCTAssertTrue(a.isSpeaker)
        XCTAssertEqual(a.queue.count, 1)
        sink.finish(); sink.finish()
        XCTAssertEqual(sink.log.last, "sound:Basso")
    }

    func testTheClaimCarriesTheMuteState() {
        let sink = FakeSink()
        let a = announcer(sink, muted: { true })
        XCTAssertTrue(a.claimBody(client: "c1").contains("\"muted\":true"))
        XCTAssertTrue(a.claimBody(client: "c1").contains("\"client\":\"c1\""))
    }

    func testTheOldChimeStopsOnceTheDaemonSpeaksForItself() {
        let m = MonitorModel()
        var chimes = 0
        m.onAttention = { chimes += 1 }
        func sidebar(_ ids: [UInt64]) -> SidebarView {
            var r = SidebarView()
            var s = SidebarSection()
            s.state = "needs_attention"
            s.rows = ids.map { i in var t = TaskRow(); t.id = i; return t }
            r.sections = [s]
            return r
        }
        m.noteAttention(sidebar([]))
        m.noteAttention(sidebar([1]))
        XCTAssertEqual(chimes, 1)
        m.announcer.handle(claim: "{\"speaker\":false,\"announcements\":[]}")
        m.noteAttention(sidebar([1, 2]))
        XCTAssertEqual(chimes, 1)
    }
}
