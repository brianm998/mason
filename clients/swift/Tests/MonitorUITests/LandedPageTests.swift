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
}
