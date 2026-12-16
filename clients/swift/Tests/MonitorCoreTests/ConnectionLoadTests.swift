// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest

@testable import MonitorCore

/// Task #2848: liveness is recorded off the main actor, visibility flips resubscribe once, and
/// building a subscription sends nothing. No test waits for a clock: time and the debounce are injected.
@MainActor
extension MonitorCoreTests {
    private final class Clock: @unchecked Sendable {
        var now = Date(timeIntervalSince1970: 1_000)
    }

    private func loadConnection(_ clock: Clock) -> MonitorConnection {
        var t = ConnectionTiming()
        t.stallAfter = 15
        t.clock = { clock.now }
        return MonitorConnection(model: MonitorModel(), discover: { nil }, timing: t, makeSocket: { FakeSocket() })
    }

    func testFramesThatArrivedKeepTheConnectionAliveWhileTheMainActorIsBusy() {
        let clock = Clock()
        let c = loadConnection(clock)
        let info = DaemonInfo(port: 1)
        c.liveness.record(clock.now)
        clock.now += 20
        // A frame was read (the receive task records it) but the main actor has not applied it yet.
        c.liveness.record(clock.now)
        XCTAssertNoThrow(try c.watch(info: info, now: nil, lastPing: clock.now))
    }

    func testNoFramesStillStalls() {
        let clock = Clock()
        let c = loadConnection(clock)
        c.liveness.record(clock.now)
        clock.now += 20
        XCTAssertThrowsError(try c.watch(info: DaemonInfo(port: 1), now: nil, lastPing: clock.now))
    }

    func testTenVisibilityFlipsSendOneSubscription() {
        let model = MonitorModel()
        var pending: [@MainActor () -> Void] = []
        model.scheduleResubscribe = { pending.append($0) }
        var sends = 0
        model.subscribe = { sends += 1 }
        for i in 0..<10 { model.visible = i % 2 == 1 }
        XCTAssertEqual(sends, 0)
        for f in pending { f() }
        XCTAssertEqual(sends, 1, "only the last flip of the burst resubscribes")
    }

    func testSubscriptionForHealthAndSettingsSendsNoCommands() {
        let model = MonitorModel()
        var commands = 0
        model.sender = { _ in commands += 1 }
        model.go(.health)
        _ = MonitorConnection.subscribe(for: model)
        model.go(.settings)
        _ = MonitorConnection.subscribe(for: model)
        XCTAssertEqual(commands, 0)
    }

    func testLoadHealthSendsResourcesAndHealthOnce() {
        let model = MonitorModel()
        var paths: [String] = []
        model.sender = { c in if case .raw(let r)? = c.body { paths.append(r.path) } }
        model.loadHealth()
        XCTAssertEqual(paths, ["/resources", "/health"])
    }
}
