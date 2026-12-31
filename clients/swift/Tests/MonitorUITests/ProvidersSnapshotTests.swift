// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
@testable import MonitorCore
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

    // Task 4594: a paced card is not drawn as plain accepting; the moved sentence wraps at phone width.
    func testPacingAndMovedSentenceRender() {
        let model = MonitorModel()
        var p = Mason_V1_ProviderStatus()
        p.name = "claude"; p.adapterName = "claude"; p.billing = "subscription"; p.availability = "accepting"
        let plain = render(ProviderCardView(model: model, card: ProviderCard(p)).frame(width: 340).fixedSize(horizontal: false, vertical: true))
        p.paced = true
        p.pacingText = "Pacing: usage window will not last (5-hour at 47%, rising 38%/h); new tasks start when the pace allows"
        let paced = render(ProviderCardView(model: model, card: ProviderCard(p)).frame(width: 340).fixedSize(horizontal: false, vertical: true))
        XCTAssertNotNil(paced)
        XCTAssertNotEqual(plain, paced)
        let text = "Claude is out until 21:10; 9 sessions moved to Codex"
        func height(_ width: CGFloat) -> Int {
            image(ProviderMovedNote(text: text).frame(width: width, alignment: .leading).fixedSize(horizontal: false, vertical: true))?.height ?? 0
        }
        XCTAssertGreaterThan(height(900), 0)
        XCTAssertGreaterThan(height(200), height(900), "the sentence wraps rather than being cut")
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
        let handled = render(ProviderCardView(model: model, card: cards[0], rank: "2nd", handle: AnyView(ProviderDragHandle(name: "a"))))
        XCTAssertNotEqual(first, second)
        XCTAssertNotEqual(second, handled)
    }

    private func image<V: View>(_ v: V) -> CGImage? {
        let r = ImageRenderer(content: v.environment(\.theme, Theme(dark: false, scale: 1)))
        r.scale = 1
        return r.cgImage
    }

    // Task 2259: a long label wraps onto more lines and the card grows; nothing is cut off with "…".
    func testLongLabelWrapsAndCardGrows() {
        let model = MonitorModel()
        func card(_ label: String, extra: Bool) -> some View {
            var p = Mason_V1_ProviderStatus()
            p.name = "claude"; p.label = label; p.adapterName = "claude"; p.billing = "subscription"
            p.availability = "accepting"; p.costsExtraNow = extra
            return ProviderCardView(model: model, card: ProviderCard(p))
                .frame(width: 320).fixedSize(horizontal: false, vertical: true)
        }
        let long = String(repeating: "Work account for the long running batch ", count: 4)
        for extra in [false, true] {
            guard let short = image(card("Work", extra: extra)), let wrapped = image(card(long, extra: extra)) else {
                return XCTFail("cards did not render")
            }
            XCTAssertEqual(wrapped.width, short.width)
            // A truncated label stays one line, so the card would keep the short card's height;
            // the long label takes at least two more lines.
            XCTAssertGreaterThan(wrapped.height, short.height + 20, "extra: \(extra)")
        }
        // The header's drag hint shows for an owner with two or more cards, and wraps when narrow.
        let owner = MonitorModel()
        owner.isOwner = true
        func header(_ n: Int, width: CGFloat) -> CGImage? {
            image(ProvidersHeader(model: owner, cardCount: n).frame(width: width, alignment: .leading).fixedSize(horizontal: false, vertical: true))
        }
        guard let one = header(1, width: 900), let three = header(3, width: 900), let narrow = header(3, width: 300) else {
            return XCTFail("header did not render")
        }
        XCTAssertNotEqual(png(one), png(three))
        XCTAssertGreaterThan(narrow.height, three.height)
    }

    // Task 2259: a drag in progress draws a strip above every card, the dotted placeholder in the
    // landing slot and the green strip with its label above it.
    func testMidDragStripsAndPlaceholder() {
        let model = MonitorModel()
        model.isOwner = true
        let cards = ["a", "b", "c"].map { n -> ProviderCard in
            var p = Mason_V1_ProviderStatus()
            p.name = n; p.adapterName = "claude"; p.billing = "subscription"; p.availability = "accepting"
            return ProviderCard(p)
        }
        func layout(_ preview: (from: Int, to: Int)?) -> some View {
            ProviderCardsLayout(model: model, cards: cards, preview: preview)
                .frame(width: 1100, alignment: .topLeading).fixedSize(horizontal: false, vertical: true)
        }
        XCTAssertEqual(ProviderCards.stripState(index: 1, from: 2, to: 1).text, "Increase priority")
        guard let idle = image(layout(nil)), let unmoved = image(layout((2, 2))), let moved = image(layout((2, 1))) else {
            return XCTFail("layout did not render")
        }
        // The strips push every card down.
        XCTAssertGreaterThan(unmoved.height, idle.height)
        XCTAssertNotEqual(png(unmoved), png(moved))
        XCTAssertNotEqual(png(idle), png(moved))
        // The phone list draws the same drag.
        let phone = image(ProviderCardsLayout(model: model, cards: cards, compact: true, preview: (2, 1))
            .frame(width: 360, alignment: .topLeading).fixedSize(horizontal: false, vertical: true))
        XCTAssertNotNil(phone)
    }

    private func png(_ cg: CGImage) -> Data? {
        NSBitmapImageRep(cgImage: cg).representation(using: .png, properties: [:])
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

    // Task 4780: a running, a stopped and a stopping server each draw their own card; a user who
    // may not act gets no button.
    func testServerControlStatesRenderAndDiffer() {
        func page(_ state: String, owner: Bool = true) -> [UInt8]? {
            let model = MonitorModel()
            ProvidersPhoneFitTests.controlled(model, state)
            model.isOwner = owner
            let cards = ProviderCards.ordered(model.usage?.providers ?? [])
            return render(ProviderCardsLayout(model: model, cards: cards).frame(width: 1100, alignment: .topLeading)
                .fixedSize(horizontal: false, vertical: true))
        }
        let pages = ["running", "stopped", "stopping"].map { page($0) }
        XCTAssertFalse(pages.contains(nil))
        XCTAssertEqual(Set(pages).count, 3)
        XCTAssertNotEqual(page("running"), page("running", owner: false))
    }

    // Task 4744: a page with one subscription account and two local ones, drawn offscreen.
    func testLocalCardsDrawLiveFiguresAndGraph() {
        let model = MonitorModel()
        ProvidersPhoneFitTests.mixed(model)
        let cards = ProviderCards.ordered(model.usage?.providers ?? [])
        func page() -> [UInt8]? {
            render(ProviderCardsLayout(model: model, cards: cards).frame(width: 1100, alignment: .topLeading)
                .fixedSize(horizontal: false, vertical: true))
        }
        let live = page()
        XCTAssertNotNil(live)
        var r = Mason_V1_CommandResult()
        r.id = "prov-live"; r.ok = true; r.json = "{}"
        model.handleProviders(r)
        XCTAssertNotEqual(live, page())
        // The graph has a fixed scale: 5 % is drawn low, not at the top.
        func graph(_ gpu: Double) -> [UInt8]? {
            let point = Mason_V1_ProviderLivePoint.with { $0.atMs = 600_000; $0.hasGpu_p = true; $0.gpuPercent = gpu }
            var older = point
            older.atMs = 300_000
            return ProviderGpuGraph(points: [older, point], endMs: 600_000).flatMap {
                render(ProviderGpuGraphView(graph: $0).frame(width: 300).padding(.vertical, 20))
            }
        }
        XCTAssertNotNil(graph(5))
        XCTAssertNotEqual(graph(5), graph(100))
    }
}
