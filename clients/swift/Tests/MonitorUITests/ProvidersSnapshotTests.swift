// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// The Providers cards and the add dialog drawn offscreen (ImageRenderer; nothing is put on screen).
@MainActor
final class ProvidersSnapshotTests: XCTestCase {
    private func render<V: View>(_ v: V) -> [UInt8]? {
        let r = ImageRenderer(content: v.environment(\.theme, Theme(dark: false, scale: 1)))
        r.scale = 1
        guard let cg = r.cgImage, cg.width > 50, cg.height > 50 else { return nil }
        return NSBitmapImageRep(cgImage: cg).representation(using: .png, properties: [:]).map { [UInt8]($0) }
    }

    private func card(_ availability: String, extra: Bool = false) -> ProviderCard {
        var p = Mason_V1_ProviderStatus()
        p.name = "claude"; p.adapterName = "claude"; p.billing = "subscription"; p.tier = "strong"
        p.availability = availability; p.costsExtraNow = extra
        return ProviderCard(p)
    }

    func testCardStatesRenderAndDiffer() {
        let model = MonitorModel()
        var seen: [[UInt8]] = []
        for (a, extra) in [("accepting", false), ("paused", false), ("not_logged_in", false), ("accepting", true)] {
            guard let img = render(ProviderCardView(model: model, card: card(a, extra: extra))) else { return XCTFail("\(a) did not render") }
            XCTAssertFalse(seen.contains(img), "\(a) looks like an earlier card")
            seen.append(img)
        }
    }

    func testAddDialogRenders() {
        let model = MonitorModel()
        var f = AddProviderForm()
        f.adapters = [AdapterInfo(name: "claude", install: "npm i", login: "claude login", loginNote: "", billing: ["subscription"], envFile: "")]
        let empty = render(AddProviderContent(model: model, form: f))
        f.choose(adapter: "claude")
        let chosen = render(AddProviderContent(model: model, form: f))
        XCTAssertNotNil(empty)
        XCTAssertNotEqual(empty, chosen)
    }

    // Task 2180: the serving lines are drawn on the card without expanding it.
    func testServingLinesDrawOnTheCard() {
        let model = MonitorModel()
        var p = Mason_V1_ProviderStatus()
        p.name = "claude"; p.adapterName = "claude"; p.billing = "subscription"; p.availability = "accepting"
        guard let bare = render(ProviderCardView(model: model, card: ProviderCard(p, now: 400_000))) else { return XCTFail("bare card") }
        var t = Mason_V1_ProviderTask()
        t.task = 12; t.project = "mason"; t.step = "develop"; t.model = "sonnet"; t.sinceMs = 40_000
        p.serving = [t]
        guard let busy = render(ProviderCardView(model: model, card: ProviderCard(p, now: 400_000))) else { return XCTFail("busy card") }
        XCTAssertNotEqual(bare, busy)
    }

    // Task 2180: a row with an account label draws differently from one without; the label
    // takes part in the row's equality so a change redraws it.
    func testRowAccountLabelDraws() {
        let model = MonitorModel()
        var r = TaskRow()
        r.id = 7; r.key = "#7"; r.title = "Fix"; r.project = "mason"; r.state = "running"; r.account = "claude_api_key"
        func row(_ account: String?) -> RowView {
            RowView(row: r, selected: false, canAct: false, clock: model.live, store: model.progress,
                    account: account, go: { _ in }, approve: { _ in })
        }
        XCTAssertFalse(row(nil) == row("claude_api_key"))
        XCTAssertTrue(row("claude_api_key") == row("claude_api_key"))
        let plain = render(row(nil).frame(width: 300, height: 120, alignment: .top))
        let labelled = render(row("claude_api_key").frame(width: 300, height: 120, alignment: .top))
        XCTAssertNotNil(plain)
        XCTAssertNotEqual(plain, labelled)
    }

    // Task 2190: the cards sit in a row when wide and stack when narrow; the first says Preferred.
    func testCardsLayoutWideAndNarrowAndPreferredLabel() {
        let model = MonitorModel()
        let cards = ["a", "b", "c"].map { n -> ProviderCard in
            var p = Mason_V1_ProviderStatus()
            p.name = n; p.adapterName = "claude"; p.billing = "subscription"; p.availability = "accepting"
            return ProviderCard(p)
        }
        let wide = render(ProviderCardsLayout(model: model, cards: cards).frame(width: 1100, alignment: .topLeading).fixedSize(horizontal: false, vertical: true))
        let narrow = render(ProviderCardsLayout(model: model, cards: cards).frame(width: 340, alignment: .topLeading).fixedSize(horizontal: false, vertical: true))
        XCTAssertNotNil(wide)
        XCTAssertNotNil(narrow)
        XCTAssertNotEqual(wide, narrow)
        let first = render(ProviderCardView(model: model, card: cards[0], rank: ProviderCards.rankLabel(0)))
        let second = render(ProviderCardView(model: model, card: cards[0], rank: ProviderCards.rankLabel(1)))
        let dragged = render(ProviderCardView(model: model, card: cards[0], rank: "2nd", dragStatus: "Top priority"))
        XCTAssertNotEqual(first, second)
        XCTAssertNotEqual(second, dragged)
    }

    // Task 2193: the header draws the routing picker and changes with the mode.
    func testHeaderWithRoutingPickerRenders() {
        let model = MonitorModel()
        model.providerPolicy = "fiscal-restraint"
        // The header is one short row; a fixed frame keeps it above render()'s 50-pixel floor.
        func header() -> [UInt8]? {
            render(ProvidersHeader(model: model).frame(width: 900, height: 80, alignment: .topLeading))
        }
        let without = header()
        model.providerRouting = "preferred"
        let a = header()
        model.providerRouting = "balanced"
        let b = header()
        XCTAssertNotNil(without)
        XCTAssertNotNil(a)
        XCTAssertNotEqual(without, a)
        XCTAssertNotEqual(a, b)
    }
}
