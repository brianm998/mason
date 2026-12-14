// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol
import XCTest

@testable import MonitorCore

/// #2621: the Timeline page's row packing, against `schemas/golden/timeline/*.expected.json`
/// and hand-built cases. A fixed `now`; nothing here reads a clock.
final class TimelineGeometryTests: XCTestCase {
    static let dir = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
        .appendingPathComponent("../../../../schemas/golden/timeline").standardized
    static let hour: UInt64 = 3_600_000
    static let all = Set(TimelineGeometry.barStates)

    static func golden(_ name: String) throws -> Mason_V1_TimelineView {
        try Mason_V1_TimelineView(jsonUTF8Data: Data(contentsOf: dir.appendingPathComponent("\(name).json")))
    }

    static func names() throws -> [String] {
        try FileManager.default.contentsOfDirectory(atPath: dir.path)
            .filter { $0.hasSuffix(".json") && !$0.hasSuffix(".expected.json") }
            .map { String($0.dropLast(5)) }.sorted()
    }

    static func rows(_ l: TimelineGeometry.Layout) -> [[String]] {
        l.rows.map { $0.segments.map { "\($0.taskId):\($0.state)" } }
    }

    func testEveryGoldenPacksAsExpected() throws {
        let names = try Self.names()
        XCTAssertEqual(names.count, 6)
        for n in names {
            let v = try Self.golden(n)
            let exp = try JSONSerialization.jsonObject(
                with: Data(contentsOf: Self.dir.appendingPathComponent("\(n).expected.json"))) as! [String: Any]
            for (key, visible) in [("all", Self.all), ("queuedHidden", Self.all.subtracting(["queued"]))] {
                let want = (exp[key] as! [String: Any])["rows"] as! [[String]]
                let l = TimelineGeometry.layout(v, visible: visible, fromMs: v.fromMs, nowMs: v.nowMs)
                XCTAssertEqual(Self.rows(l), want, "\(n) \(key)")
            }
        }
    }

    // MARK: Built cases

    private func task(_ id: UInt64, _ spans: [(String, UInt64, UInt64)]) -> Mason_V1_TimelineTask {
        var t = Mason_V1_TimelineTask()
        t.id = id; t.key = "#\(id)"; t.title = "Task \(id)"
        t.spans = spans.map { var s = Mason_V1_TimelineSpan(); s.state = $0.0; s.startMs = $0.1 * Self.hour; s.endMs = $0.2 * Self.hour; return s }
        return t
    }

    private func view(_ tasks: [Mason_V1_TimelineTask]) -> Mason_V1_TimelineView {
        var v = Mason_V1_TimelineView(); v.fromMs = 0; v.nowMs = 100 * Self.hour; v.tasks = tasks; return v
    }

    private func layout(_ v: Mason_V1_TimelineView, hidden: Set<String> = [], from: UInt64 = 0) -> TimelineGeometry.Layout {
        TimelineGeometry.layout(v, visible: Self.all.subtracting(hidden), fromMs: from * Self.hour, nowMs: 100 * Self.hour)
    }

    func testALandedTaskFreesItsRowForALaterTaskNotAnEarlierOne() {
        let landed = task(1, [("developing", 10, 20), ("landing", 20, 21), ("landed", 21, 0)])
        // Starts after the badge (21 h + 100/60 h): shares the row. Starts inside the badge: gets row 1.
        let after = task(2, [("developing", 30, 0)])
        let during = task(3, [("developing", 22, 0)])
        let l = layout(view([landed, after]))
        XCTAssertEqual(l.rows.count, 1)
        XCTAssertEqual(l.rows[0].taskIds, [1, 2])
        XCTAssertEqual(l.rows[0].badges.count, 1)
        let l2 = layout(view([landed, during]))
        XCTAssertEqual(l2.rows.map(\.taskIds), [[1], [3]])
    }

    func testAFailedTaskKeepsItsRowHeld() {
        let failed = task(1, [("developing", 10, 20), ("failed", 20, 0)])
        let later = task(2, [("developing", 50, 0)])
        XCTAssertEqual(layout(view([failed, later])).rows.map(\.taskIds), [[1], [2]])
    }

    func testACanceledTaskEndsAtItsTick() {
        let canceled = task(1, [("developing", 10, 20), ("canceled", 20, 0)])
        let later = task(2, [("developing", 30, 0)])
        let l = layout(view([canceled, later]))
        XCTAssertEqual(l.rows.map(\.taskIds), [[1, 2]])
        XCTAssertEqual(l.rows[0].ticks.count, 1)
        XCTAssertFalse(l.rows[0].segments.contains { $0.state == "canceled" || $0.state == "landed" })
    }

    func testHidingAMiddleStateKeepsTheRowAndLeavesAGap() {
        let a = task(1, [("developing", 10, 20), ("queued", 20, 30), ("testing", 30, 0)])
        let b = task(2, [("developing", 25, 0)])
        let shown = layout(view([a, b]))
        let hid = layout(view([a, b]), hidden: ["queued"])
        XCTAssertEqual(shown.rows.map(\.taskIds), hid.rows.map(\.taskIds))
        XCTAssertEqual(Self.rows(hid)[0], ["1:developing", "1:testing"])
    }

    func testATaskWithOnlyHiddenStatesIsGone() {
        let q = task(1, [("queued", 10, 0)])
        XCTAssertTrue(layout(view([q]), hidden: ["queued"]).isEmpty)
    }

    func testAClippedSpanKeepsItsRealTimes() {
        let t = task(1, [("developing", 10, 60)])
        let l = layout(view([t]), from: 40)
        let s = l.rows[0].segments[0]
        XCTAssertEqual(s.x0, 0)
        XCTAssertEqual(s.realStart, 10 * Self.hour)
        XCTAssertEqual(s.realEnd, 60 * Self.hour)
        XCTAssertEqual(s.x1, 20.0 / 60.0, accuracy: 1e-9)
    }

    func testARunningSpanReachesNow() {
        let l = layout(view([task(1, [("testing", 90, 0)])]))
        let s = l.rows[0].segments[0]
        XCTAssertTrue(s.running)
        XCTAssertEqual(s.x1, 1)
        XCTAssertEqual(s.realEnd, 100 * Self.hour)
    }

    func testTicksFollowTheSpan() {
        XCTAssertEqual(TimelineGeometry.axisTicks(fromMs: 0, nowMs: 6 * Self.hour).count, 7)
        XCTAssertEqual(TimelineGeometry.axisTicks(fromMs: 0, nowMs: 24 * Self.hour).count, 9)
        XCTAssertEqual(TimelineGeometry.axisTicks(fromMs: 0, nowMs: 168 * Self.hour).count, 8)
    }

    func testHoverText() {
        var s = TimelineGeometry.Segment(taskId: 123, key: "#123", title: "Title", state: "testing", x0: 0, x1: 1,
                                         realStart: 0, realEnd: 72 * 60_000, running: false, first: true)
        let clock: (UInt64) -> String = { "t\($0 / 60_000)" }
        XCTAssertEqual(TimelineGeometry.hover(s, clock: clock), "#123 Title — Testing — 1 h 12 min (t0–t72)")
        s.running = true; s.realEnd = 23 * 60_000
        XCTAssertEqual(TimelineGeometry.hover(s, clock: clock), "#123 Title — Testing — 23 min so far (since t0)")
        s.state = "needs_attention"
        XCTAssertTrue(TimelineGeometry.hover(s, clock: clock).contains("Needs attention"))
    }
}
