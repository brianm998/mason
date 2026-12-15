// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import MonitorCore

final class WatchdogTests: XCTestCase {
    func testPingsOutsideTheWindowDropOut() {
        var s = LatenessStats(thresholdMs: 100, windowMs: 600_000)
        s.record(lateMs: 900, atMs: 0)
        s.record(lateMs: 150, atMs: 300_000)
        s.record(lateMs: 5, atMs: 700_000)
        XCTAssertEqual(s.window(now: 700_000), LatenessWindow(pings: 2, late: 1, worstMs: 150, totalLateMs: 150))
        XCTAssertEqual(s.sinceLaunch, LatenessWindow(pings: 3, late: 2, worstMs: 900, totalLateMs: 1050))
        XCTAssertEqual(s.window(now: 2_000_000).pings, 0)
    }

    func testStartWithTheReleaseConfigCreatesTheTimer() {
        XCTAssertEqual(WatchdogConfig.release.intervalMs, 250)
        XCTAssertEqual(WatchdogConfig.release.thresholdMs, 100)
        XCTAssertEqual(WatchdogConfig.release.logAboveMs, 1000)
        let w = MainThreadWatchdog()
        XCTAssertFalse(w.isRunning)
        w.start(config: .release)
        XCTAssertTrue(w.isRunning)
        w.stop()
        XCTAssertFalse(w.isRunning)
    }

    func testOnlyAPingOverASecondIsLogged() {
        final class Lines: @unchecked Sendable { var all: [String] = [] }
        let lines = Lines()
        let w = MainThreadWatchdog()
        w.arm(config: .release, log: { lines.all.append($0) })
        w.note(lateMs: 500)
        w.note(lateMs: 1500)
        XCTAssertEqual(lines.all, ["main thread blocked for 1500 ms"])
    }

    func testTheLineWords() {
        XCTAssertEqual(
            LatenessWindow(pings: 2000, late: 31, worstMs: 640, totalLateMs: 5000).line(windowMinutes: 10),
            "UI thread: worst 640 ms late in the last 10 minutes, 31 late pings")
        XCTAssertEqual(LatenessWindow(late: 1).line(windowMinutes: 10), "UI thread: worst 0 ms late in the last 10 minutes, 1 late ping")
    }

    private final class Fake: @unchecked Sendable {
        var now = 0.0
        var held: [@Sendable () -> Void] = []
        var state = AppVisibility.frontmost
        var lines: [String] = []
        var samples: [Double] = []
        var completions: [@Sendable (URL) -> Void] = []
        func make() -> MainThreadWatchdog {
            MainThreadWatchdog(clock: { self.now }, post: { self.held.append($0) }, appState: { self.state },
                               sampler: { ms, completed in
                                   self.samples.append(ms)
                                   self.completions.append(completed)
                               })
        }
    }

    func testABlockedMainQueueIsOneSampleAndOneLine() {
        let f = Fake()
        let w = f.make()
        w.arm(config: .release, log: { f.lines.append($0) })  // no timer: ticks are driven by hand
        for _ in 0..<14 { w.tick(); f.now += 250 }
        XCTAssertEqual(f.held.count, 1)
        f.now = 3500
        f.held.removeFirst()()
        XCTAssertEqual(f.lines, ["main thread blocked for 3500 ms"])
        XCTAssertEqual(w.recent(), LatenessWindow(pings: 1, late: 1, worstMs: 3500, totalLateMs: 3500))
        w.tick()
        XCTAssertEqual(f.held.count, 1)  // answered, so the next ping goes out
    }

    func testAHiddenPingCountsInTheBackgroundWindowOnly() {
        let f = Fake()
        let w = f.make()
        w.arm(config: .release, log: { f.lines.append($0) })
        f.state = .hidden
        w.tick(); f.now = 1500
        f.held.removeFirst()()
        XCTAssertEqual(w.recent(), LatenessWindow())
        XCTAssertEqual(w.recentBackground(), LatenessWindow(pings: 1, late: 1, worstMs: 1500, totalLateMs: 1500))
        XCTAssertEqual(f.lines, ["main thread blocked for 1500 ms (app in background)"])
    }

    func testTheBackgroundLineWords() {
        XCTAssertEqual(
            LatenessWindow(pings: 3, late: 2, worstMs: 3500, totalLateMs: 5000).backgroundLine(windowMinutes: 10),
            "In the background: worst 3500 ms late in the last 10 minutes, 2 late pings")
    }

    #if os(macOS) && !MASON_APP_STORE
    func testSampleOnceEvenWhenStuckBeyondCooldown() {
        for config in [WatchdogConfig.release, .debug] {
            let f = Fake()
            let w = f.make()
            w.arm(config: config)
            w.tick()
            f.now = 2000
            w.tick()
            XCTAssertTrue(f.samples.isEmpty)
            f.now = 2001
            w.tick()
            f.now = 400_000
            for _ in 0..<10 { w.tick() }
            XCTAssertEqual(f.samples, [2001])
            let url = URL(fileURLWithPath: "/tmp/report.txt")
            f.completions.first?(url)
            XCTAssertNil(w.lastStall())
            f.held.removeFirst()()
            XCTAssertEqual(w.lastStall()?.durationMs, 400_000)
            XCTAssertEqual(w.lastStall()?.report, url)
        }
    }

    func testEarlyAnswerAndLastKnownHiddenSkipSampling() {
        let f = Fake()
        let w = f.make()
        w.tick()
        f.now = 1999
        w.tick()
        f.state = .hidden
        f.held.removeFirst()()
        XCTAssertTrue(f.samples.isEmpty)
        w.tick()
        f.state = .visible
        f.now += 3000
        w.tick()
        f.held.removeFirst()()
        XCTAssertTrue(f.samples.isEmpty)
        XCTAssertNil(w.lastStall()?.report)
    }

    func testStoreDoesNotRunSampler() {
        let f = Fake()
        let w = f.make()
        w.arm(config: .release, flavour: .store)
        w.tick()
        f.now = 3500
        w.tick()
        XCTAssertTrue(f.samples.isEmpty)
        f.held.removeFirst()()
        XCTAssertEqual(w.lastStall()?.durationMs, 3500)
    }

    func testCooldownAndCompletionAfterRecovery() {
        let f = Fake()
        let w = f.make()
        func block(until end: Double) {
            w.tick()
            f.now = end
            w.tick()
            f.held.removeFirst()()
        }
        block(until: 3000)
        XCTAssertEqual(f.samples.count, 1)
        block(until: 6000)
        XCTAssertEqual(f.samples.count, 1)
        let url = URL(fileURLWithPath: "/tmp/report.txt")
        f.completions.first?(url)
        XCTAssertNil(w.lastStall()?.report)
        block(until: 303_001)
        XCTAssertEqual(f.samples.count, 2)
        f.completions.last?(url)
        XCTAssertEqual(w.lastStall()?.report, url)
    }

    func testPruneKeepsTenNewestReportsAndUnrelatedFiles() throws {
        let files = FileManager.default
        let dir = files.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try files.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? files.removeItem(at: dir) }
        let reports = (1...13).map { String(format: "monitor-stall-20261214-1200%02d.txt", $0) }
        let unrelated = ["other.txt", "monitor-stall-000.log"]
        for name in reports + unrelated { try Data().write(to: dir.appendingPathComponent(name)) }
        try StallSampler.prune(in: dir)
        XCTAssertEqual(try files.contentsOfDirectory(atPath: dir.path).sorted(),
                       (Array(reports.suffix(10)) + unrelated).sorted())
    }
    #endif
}
