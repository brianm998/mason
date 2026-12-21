// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// s2176: the Landed page drawn offscreen (ImageRenderer; nothing is put on screen).
@MainActor
final class LandedPageTests: XCTestCase {
    private func card(_ id: UInt64, _ title: String) -> Mason_V1_LandedCard {
        var c = Mason_V1_LandedCard()
        c.id = id; c.key = "T-\(id)"; c.title = title; c.landedMs = 1_000_000; c.priority = "normal"
        return c
    }

    private func fixture() -> LandedView {
        var unreleased = Mason_V1_LandedGroup(); unreleased.release = "Not released yet"
        unreleased.cards = [card(9, "Newest"), card(8, "Next")]
        var older = Mason_V1_LandedGroup(); older.release = "v1.0"; older.tag = "v1.0"
        older.cards = [card(5, "Old")]
        var a = Mason_V1_LandedColumn(); a.project = "alpha"; a.groups = [unreleased, older]; a.hidden = 3
        var plain = Mason_V1_LandedGroup(); plain.cards = [card(7, "Solo")]
        var b = Mason_V1_LandedColumn(); b.project = "beta"; b.groups = [plain]
        var v = LandedView(); v.columns = [a, b]
        return v
    }

    func testCardsAreNewestFirstAndHeadingsLeadTheirGroups() {
        let v = fixture()
        XCTAssertEqual(LandedRules.cardIds(v.columns[0]), [9, 8, 5])
        XCTAssertEqual(LandedRules.cardId(9), "landed:card:9")
        XCTAssertEqual(LandedRules.columnKey("alpha"), "landed:alpha")
        XCTAssertEqual(LandedRules.hiddenText(3), "3 older landed tasks not shown")
        XCTAssertEqual(LandedRules.hiddenText(1), "1 older landed task not shown")
        XCTAssertNil(LandedRules.hiddenText(0))
        XCTAssertEqual(v.columns[0].groups.map(\.release), ["Not released yet", "v1.0"])
        XCTAssertEqual(v.columns[1].groups.map(\.release), [""])
    }

    func testPageRendersFixtureAndEmpty() {
        let m = MonitorModel()
        m.go(.landed)
        for v in [fixture(), LandedView()] {
            m.landed = v
            let r = ImageRenderer(content: LandedPage(model: m, nowMs: 2_000_000)
                .environment(\.theme, Theme(dark: false, scale: 1)).frame(width: 900, height: 600))
            r.scale = 1
            XCTAssertNotNil(r.cgImage)
        }
    }

    func testCardsStayInsideTheProjectCardAtNarrowWidths() throws {
        let prefs = MemoryPreferences()
        prefs.setString(TaskCardSize.xxl.name, for: "taskCard.size.\(TaskCardGrid.landedView)")
        let m = MonitorModel(preferences: prefs)
        XCTAssertEqual(m.taskCardSize(view: TaskCardGrid.landedView, fallback: TaskCardGrid.landedDefault), .xxl)
        let bg = Color(red: 1, green: 0, blue: 1)
        for zoom in [1.0, 1.5] {
            for w in [200.0, 325.0] {
                let theme = Theme(dark: false, scale: zoom)
                let pad = theme.spacing
                let view = LandedColumnView(model: m, column: fixture().columns[0], nowMs: 2_000_000)
                    .environment(\.landingInnerWidth, w)
                    .padding(pad)
                    .frame(width: w + 2 * pad, alignment: .leading)
                    .background(bg)
                    .environment(\.theme, theme)
                let r = ImageRenderer(content: view)
                r.scale = 1
                let img = try XCTUnwrap(r.cgImage)
                let rep = NSBitmapImageRep(cgImage: img)
                func isBg(_ x: Int, _ y: Int) -> Bool {
                    guard x >= 0, y >= 0, x < rep.pixelsWide, y < rep.pixelsHigh, let c = rep.colorAt(x: x, y: y)?.usingColorSpace(.sRGB) else { return false }
                    return c.redComponent > 0.8 && c.greenComponent < 0.2 && c.blueComponent > 0.8
                }
                let strip = max(0, Int(pad) - 1)
                var badL = 0, badR = 0
                for y in 0..<rep.pixelsHigh { for x in 0..<strip { if !isBg(x, y) { badL += 1 }; if !isBg(rep.pixelsWide - 1 - x, y) { badR += 1 } } }
                print("s3468 w=\(w) zoom=\(zoom) pad=\(pad) size=\(rep.pixelsWide)x\(rep.pixelsHigh) badL=\(badL) badR=\(badR) c00=\(String(describing: rep.colorAt(x: 0, y: 0))) cmid=\(String(describing: rep.colorAt(x: rep.pixelsWide / 2, y: 0)))")
                for y in 0..<rep.pixelsHigh {
                    for x in 0..<strip {
                        XCTAssertTrue(isBg(x, y), "left strip x=\(x) y=\(y) w=\(w) zoom=\(zoom)")
                        XCTAssertTrue(isBg(rep.pixelsWide - 1 - x, y), "right strip x=\(x) y=\(y) w=\(w) zoom=\(zoom)")
                    }
                }
                var first: Int?
                for y in Int(pad)..<min(rep.pixelsHigh, Int(pad) + 20) {
                    for x in 0..<rep.pixelsWide where !isBg(x, y) { first = min(first ?? x, x); break }
                }
                XCTAssertGreaterThanOrEqual(try XCTUnwrap(first), strip)
            }
        }
    }
}
