// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// #2621: the Timeline page drawn offscreen (ImageRenderer; nothing is put on screen).
@MainActor
final class TimelinePageTests: XCTestCase {
    private func golden() throws -> Mason_V1_TimelineView {
        let dir = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appendingPathComponent("../../../../schemas/golden/timeline").standardized
        return try Mason_V1_TimelineView(jsonUTF8Data: Data(contentsOf: dir.appendingPathComponent("landed.json")))
    }

    func testPageRendersWithAndWithoutQueued() throws {
        let v = try golden()
        let m = MonitorModel()
        m.go(.timeline)
        m.timeline = v
        for hide in [false, true] {
            if hide { m.toggleTimelineState("queued") }
            let r = ImageRenderer(content: TimelinePage(model: m, fixedNowMs: v.nowMs)
                .environment(\.theme, Theme(dark: false, scale: 1)).frame(width: 900, height: 400))
            r.scale = 1
            XCTAssertNotNil(r.cgImage)
        }
        let l = TimelineGeometry.layout(v, visible: m.timelineVisible, fromMs: v.nowMs - m.timelineSpanMs, nowMs: v.nowMs)
        XCTAssertEqual(l.rows[0].badges.count, 1, "the landed badge")
        XCTAssertEqual(l.rows[0].segments.map(\.state), ["exploring", "developing", "testing", "landing"])
    }

    func testDefaultsHideProposedAndDeferredAndShowAllResets() {
        let m = MonitorModel()
        XCTAssertEqual(m.timelineHidden, ["proposed", "deferred"])
        XCTAssertEqual(m.timelineSpanMs, 24 * 3_600_000)
        m.showAllTimelineStates()
        XCTAssertTrue(m.timelineHidden.isEmpty)
        m.toggleTimelineState("queued")
        XCTAssertEqual(m.timelineHidden, ["queued"])
    }

    func testEmptyTextNamesTheSpan() {
        XCTAssertEqual(TimelineRules.emptyText(spanMs: 24 * 3_600_000), "Nothing ran in the last 24 hours")
        XCTAssertEqual(TimelineRules.emptyText(spanMs: 72 * 3_600_000), "Nothing ran in the last 3 days")
    }

    func testHoverFormatterForFinishedAndRunning() {
        let clock: (UInt64) -> String = { _ in "10:04" }
        let done = TimelineGeometry.Segment(taskId: 7, key: "#7", title: "T", state: "queued", x0: 0, x1: 1,
                                            realStart: 0, realEnd: 90 * 60_000, running: false, first: true)
        XCTAssertEqual(TimelineGeometry.hover(done, clock: clock), "#7 T — Queued — 1 h 30 min (10:04–10:04)")
        var run = done; run.running = true
        XCTAssertTrue(TimelineGeometry.hover(run, clock: clock).hasSuffix("so far (since 10:04)"))
    }
}
