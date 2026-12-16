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

    func testLayoutSurvivesRendersAndPopoverChanges() throws {
        var v = try golden()
        let m = MonitorModel()
        m.timeline = v
        let cache = TimelineCache()
        let task = try XCTUnwrap(v.tasks.first)
        let selection = TimelineSelection(taskId: task.id, start: task.spans[0].startMs)
        for item in [nil, nil, selection, nil] {
            let body = TimelineBody(model: m, compact: true, nowMs: v.nowMs, cache: cache, popover: item)
            let renderer = ImageRenderer(content: body.frame(width: 900, height: 400))
            XCTAssertNotNil(renderer.cgImage)
        }
        XCTAssertEqual(cache.passes, 1)
        let minute = v.nowMs / 60_000
        let layout = cache.resolve(v, span: m.timelineSpanMs, visible: m.timelineVisible, nowMs: minute * 60_000 + 59_999)
        XCTAssertNotNil(selection.locate(in: layout, width: 900, height: 30))
        XCTAssertEqual(cache.passes, 1)
        let next = (minute + 1) * 60_000
        _ = cache.resolve(v, span: m.timelineSpanMs, visible: m.timelineVisible, nowMs: next)
        _ = cache.resolve(v, span: m.timelineSpanMs, visible: ["queued"], nowMs: next)
        _ = cache.resolve(v, span: m.timelineSpanMs * 2, visible: ["queued"], nowMs: next)
        v.tasks[0].title = "Updated"
        _ = cache.resolve(v, span: m.timelineSpanMs * 2, visible: ["queued"], nowMs: next)
        XCTAssertEqual(cache.passes, 5)
        XCTAssertEqual(cache.titles[task.id], "Updated")
    }

    func testBadgeTitlesMatchFirstTaskByID() throws {
        var v = try golden()
        var other = v.tasks[0]
        other.id += 1
        other.title = "Another task"
        v.tasks.append(other)
        let cache = TimelineCache()
        let layout = cache.resolve(v, span: v.nowMs - v.fromMs, visible: ["landing"], nowMs: v.nowMs)
        let badges = layout.rows.flatMap(\.badges)
        XCTAssertEqual(badges.count, 2)
        for badge in badges {
            XCTAssertEqual(cache.titles[badge.taskId], v.tasks.first { $0.id == badge.taskId }?.title)
        }
    }

    func testZoomedRenderBuildsOnlyNearbySegments() throws {
        var v = try golden()
        let m = MonitorModel()
        let step = m.timelineSpanMs / 2_000
        let start = v.nowMs - m.timelineSpanMs
        v.tasks[0].spans = (0..<2_000).map { i in
            var span = Mason_V1_TimelineSpan()
            span.state = i.isMultiple(of: 2) ? "testing" : "developing"
            span.startMs = start + UInt64(i) * step
            span.endMs = span.startMs + step
            return span
        }
        m.timeline = v
        var built = Set<UInt64>()
        let body = TimelineBody(model: m, compact: false, nowMs: v.nowMs, zoom: 10,
                                onSegmentBuilt: { built.insert($0.realStart) })
        let renderer = ImageRenderer(content: body.frame(width: 900, height: 400))
        XCTAssertNotNil(renderer.cgImage)
        // The last tenth fits, plus overscan. No bar in the first 80% should be built.
        XCTAssertTrue(Set(v.tasks[0].spans.suffix(200).map(\.startMs)).isSubset(of: built))
        XCTAssertLessThan(built.count, 400)
        XCTAssertTrue(built.allSatisfy { $0 >= start + 1_600 * step })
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
