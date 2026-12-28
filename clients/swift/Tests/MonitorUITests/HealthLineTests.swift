// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// s540, offscreen: the Health page draws the UI-thread line from the numbers it is given.
@MainActor
final class HealthLineTests: XCTestCase {
    func testLineFromInjectedNumbers() {
        let w = LatenessWindow(pings: 2400, late: 31, worstMs: 640, totalLateMs: 9000)
        XCTAssertEqual(HealthPage.uiThreadLine(w), "UI thread: worst 640 ms late in the last 10 minutes, 31 late pings")
        let page = HealthPage(model: MonitorModel(), lateness: { w })
        let host = NSHostingView(rootView: page.environment(\.theme, Theme(dark: false, scale: 1)).frame(width: 600, height: 400))
        XCTAssertGreaterThan(host.fittingSize.height, 0)
    }

    func testSlowViewsSectionShowsWithEntriesAndIsHiddenWithout() {
        let with = IntrospectionSnapshot(json: ##"{"slow_views":{"lines":["Landing (disk_free, project change): 4.0 s"]}}"##)
        XCTAssertEqual(with.slowViews, ["Landing (disk_free, project change): 4.0 s"])
        let without = IntrospectionSnapshot(json: ##"{"slow_views":{"lines":[]}}"##)
        XCTAssertEqual(without.slowViews, [])
        func height(_ lines: [String]) -> CGFloat {
            let view = SlowViewsSection(lines: lines).environment(\.theme, Theme(dark: false, scale: 1))
            return NSHostingView(rootView: view.frame(width: 600)).fittingSize.height
        }
        XCTAssertGreaterThan(height(with.slowViews), 0)
        XCTAssertEqual(height(without.slowViews), 0)
    }

    func testHealthRendersLastStallAndDesktopReportButton() throws {
        let date = Date(timeIntervalSince1970: 123456)
        let stall = MainThreadStall(ended: date, durationMs: 3500, report: URL(fileURLWithPath: "/tmp/report.txt"))
        var page = HealthPage(model: MonitorModel())
        page.lastStall = { stall }
        let theme = Theme(dark: false, scale: 1)
        XCTAssertNotNil(ImageRenderer(content: page.environment(\.theme, theme).frame(width: 600, height: 400)).cgImage)

        let row = StallReportRow(stall: stall, compact: false)
        XCTAssertEqual(row.line, "Last stall: \(date.formatted(date: .omitted, time: .standard)), 3500 ms")
        func width(_ row: StallReportRow) throws -> Int {
            try XCTUnwrap(ImageRenderer(content: row.environment(\.theme, theme).fixedSize()).cgImage).width
        }
        let textOnly = StallReportRow(stall: MainThreadStall(ended: date, durationMs: 3500), compact: false)
        XCTAssertGreaterThan(try width(row), try width(textOnly))
        XCTAssertEqual(try width(StallReportRow(stall: stall, compact: true)), try width(textOnly))
    }
}
