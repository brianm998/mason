// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MasonMascot
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// s203: the top bar stacks its groups so it fits the main window's 1000 pt minimum, shows
/// both usage windows, and grays a zero count. Offscreen only: no window, no XCUITest.
@MainActor
final class TopBarFitTests: XCTestCase {
    private func crowdedModel(attention: UInt32) -> MonitorModel {
        let model = MonitorModel()
        model.connected = true
        var h = HeaderView()
        h.attention = attention
        h.selfProject = "mason"
        h.projects = ["mason", "a-project-with-a-long-name"]
        h.counts = [
            ("needs_attention", "waiting for you", true, 3), ("queued", "queued", false, 12),
            ("exploring", "exploring", false, 0), ("developing", "developing", false, 4),
            ("testing", "testing", false, 1), ("reviewing", "reviewing", false, 0),
            ("landed", "landed", false, 120), ("stuck", "stuck", false, 0), ("canceled", "canceled", false, 0),
        ].map { (state: String, label: String, wants: Bool, n: UInt32) -> StateCount in
            var c = StateCount()
            c.state = state
            c.label = label
            c.wantsYou = wants
            c.count = n
            return c
        }
        model.header = h
        var u = UsageView()
        u.providers = [("claude", "Claude", "ok"), ("claude-second", "Claude API", "low")].map { name, label, level -> Mason_V1_ProviderStatus in
            var p = Mason_V1_ProviderStatus()
            p.name = name
            p.label = label
            p.level = level
            p.levelText = "level \(level)"
            return p
        }
        model.usage = u
        return model
    }

    private func host(_ model: MonitorModel) -> NSHostingController<some View> {
        NSHostingController(rootView: TopBar(model: model).environment(\.theme, Theme(dark: false, scale: 1)))
    }

    /// #4866: a project change empties the counts, so `ViewThatFits` may swap the bar's form and
    /// drop the old picker; the new views must be asked for all the same.
    func testAProjectChangeAsksOnceAtEveryBarWidth() {
        for width: CGFloat in [1000, 1200, 1400, 2000] {
            let model = crowdedModel(attention: 3)
            var header = model.header!
            header.counts = header.counts.map { var c = $0; c.count = max(c.count, 1); return c }
            model.header = header
            var asked: [String] = []
            model.subscribe = { asked.append(model.project) }
            let view = NSHostingView(rootView: AnyView(TopBar(model: model).environment(\.theme, Theme(dark: false, scale: 1))))
            view.frame = NSRect(x: 0, y: 0, width: width, height: 400)
            // A window that is never ordered in: a window-less host evaluates no bodies on the CI runner.
            let window = NSWindow(contentRect: view.frame, styleMask: [.titled], backing: .buffered, defer: true)
            window.isReleasedWhenClosed = false
            window.contentView = view
            func settle() {
                for _ in 0..<5 {
                    view.layoutSubtreeIfNeeded()
                    if let rep = view.bitmapImageRepForCachingDisplay(in: view.bounds) { view.cacheDisplay(in: view.bounds, to: rep) }
                    RunLoop.main.run(until: Date().addingTimeInterval(0.02))
                }
            }
            settle()
            asked = []
            model.project = "mason"
            settle()
            XCTAssertEqual(asked, ["mason"], "\(width) pt")
            window.contentView = nil
        }
    }

    func testCrowdedTopBarFitsTheMainWindowMinimum() {
        for attention: UInt32 in [0, 3] {
            // Width 0 asks for the least the bar can be: the text may truncate, nothing else gives.
            let least = host(crowdedModel(attention: attention)).sizeThatFits(in: CGSize(width: 0, height: 10_000))
            XCTAssertLessThanOrEqual(least.width, 1000, "attention \(attention): the top bar needs at least \(least.width) pt")
        }
    }

    func testTopBarIsTwoRowsTallInTheStackedGroups() {
        let one = host(crowdedModel(attention: 3)).sizeThatFits(in: CGSize(width: 1000, height: 10_000))
        XCTAssertGreaterThan(one.height, 0)
        XCTAssertLessThan(one.width, 1000.5)
    }

    func testProviderCardsAreTheAccountsInOrderWithTheirLevels() {
        let chips = ProviderChip.ordered(crowdedModel(attention: 0).usage!.providers)
        XCTAssertEqual(chips.map(\.label), ["Claude", "Claude API"])
        XCTAssertEqual(chips.map(\.level), [.ok, .low])
        let theme = Theme(dark: false, scale: 1)
        XCTAssertEqual(providerToneColor(theme, .ok), theme.ok)
        XCTAssertEqual(providerToneColor(theme, .caution), theme.slow)
        XCTAssertEqual(providerToneColor(theme, .error), theme.attention)
        XCTAssertEqual(providerToneColor(theme, .neutral), theme.muted)
    }

    /// Task 2188: the providers row with one account per colour (green, yellow, red, grey),
    /// rendered offscreen for the stage note.
    func testRenderTheProviderCardsOffscreen() throws {
        let dir = ProcessInfo.processInfo.environment["MASON_TOPBAR_IMAGES"].map { URL(fileURLWithPath: $0) }
            ?? FileManager.default.temporaryDirectory.appendingPathComponent("topbar-s2235")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let model = MonitorModel()
        var u = UsageView()
        u.providers = [("claude", "Claude", "ok"), ("api", "Claude API", "low"), ("codex", "Codex", "waiting"), ("local", "Local", "")]
            .map { name, label, level -> Mason_V1_ProviderStatus in
                var p = Mason_V1_ProviderStatus()
                p.name = name
                p.label = label
                p.level = level
                return p
            }
        model.usage = u
        XCTAssertEqual(ProviderChip.ordered(u.providers).map(\.level.tone), [.ok, .caution, .error, .neutral])
        let r = ImageRenderer(content: TopBarProviders(model: model).padding(8).environment(\.theme, Theme(dark: false, scale: 1)))
        r.scale = 2
        let png = r.nsImage.flatMap { $0.tiffRepresentation }.flatMap { NSBitmapImageRep(data: $0)?.representation(using: .png, properties: [:]) }
        XCTAssertNotNil(png)
        XCTAssertGreaterThan(r.nsImage?.size.height ?? 0, 0)
        try png?.write(to: dir.appendingPathComponent("topbar-providers.png"))

        // Task 2261: the label sits over the cards, so the group is narrower than the label and
        // the widest card side by side (which is what it was at least when they shared a row).
        let theme = Theme(dark: false, scale: 1)
        func width(_ v: some View) -> CGFloat {
            let r = ImageRenderer(content: v.environment(\.theme, theme))
            r.scale = 2
            return r.nsImage?.size.width ?? 0
        }
        let widest = try XCTUnwrap(ProviderChip.ordered(u.providers).first { $0.label == "Claude API" })
        let group = width(TopBarProviders(model: model))
        let label = width(TopBarProvidersLabel(model: model))
        let card = width(ProviderChipView(chip: widest) {})
        XCTAssertGreaterThan(label, 0)
        XCTAssertGreaterThan(card, 0)
        XCTAssertLessThan(group, label + card, "group \(group) pt, label \(label) pt, card \(card) pt")
        print("s2293 widths: group \(group) label \(label) card \(card)")
    }

    /// Task 2261: how much taller the bar gets for the label line over the cards, printed for
    /// the stage note (the group is measured against the bar without it; nothing is asserted).
    func testMeasureTheProvidersGroupAgainstTheBar() {
        let model = crowdedModel(attention: 3)
        let with = host(model).sizeThatFits(in: CGSize(width: 1000, height: 10_000))
        let without = crowdedModel(attention: 3)
        without.usage = nil
        let bare = host(without).sizeThatFits(in: CGSize(width: 1000, height: 10_000))
        let group = NSHostingController(rootView: TopBarProviders(model: model).environment(\.theme, Theme(dark: false, scale: 1)))
            .sizeThatFits(in: CGSize(width: 1000, height: 10_000))
        XCTAssertGreaterThan(with.height, 0)
        print("s2293 heights: bar with providers \(with.height), bar without \(bare.height), group \(group.height)")
    }

    func testZeroCountIsMutedAndNonZeroIsNot() {
        let theme = Theme(dark: false, scale: 1)
        XCTAssertEqual(tileCountColor(theme, count: 0, wants: false, connected: true), theme.muted)
        XCTAssertEqual(tileCountColor(theme, count: 5, wants: false, connected: true), theme.text)
        XCTAssertEqual(tileCountColor(theme, count: 0, wants: true, connected: true), theme.attention)
        XCTAssertEqual(tileCountColor(theme, count: 0, wants: false, connected: false), theme.text)
    }

    /// Writes the bar at 1000 pt, with and without the indicator, for the stage note.
    func testRenderTheTopBarOffscreen() throws {
        let dir = ProcessInfo.processInfo.environment["MASON_TOPBAR_IMAGES"].map { URL(fileURLWithPath: $0) }
            ?? FileManager.default.temporaryDirectory.appendingPathComponent("topbar-s203")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        for (name, attention, width) in [("with-attention", UInt32(3), CGFloat(1000)), ("without-attention", UInt32(0), 1000), ("wide", UInt32(3), 2400)] {
            let view = TopBar(model: crowdedModel(attention: attention))
                .environment(\.theme, Theme(dark: false, scale: 1)).frame(width: width)
            let r = ImageRenderer(content: view)
            r.scale = 2
            let png = r.nsImage.flatMap { $0.tiffRepresentation }.flatMap { NSBitmapImageRep(data: $0)?.representation(using: .png, properties: [:]) }
            XCTAssertNotNil(png)
            try png?.write(to: dir.appendingPathComponent("topbar-\(name).png"))
        }
    }

    // s334: the picture at the left of the bar is the busiest active state's.
    private func countsModel(_ pairs: [(String, UInt32)]) -> MonitorModel {
        let model = MonitorModel()
        model.connected = true
        var h = HeaderView()
        h.counts = pairs.map { p -> StateCount in
            var c = StateCount()
            c.state = p.0
            c.label = p.0
            c.count = p.1
            return c
        }
        model.header = h
        return model
    }

    func testBusiestStateIgnoresHistoryAndBreaksTiesLate() {
        XCTAssertEqual(countsModel([("testing", 7), ("developing", 3), ("landed", 40)]).busiestState?.state, "testing")
        XCTAssertEqual(countsModel([("developing", 3), ("testing", 3)]).busiestState?.state, "testing")
        XCTAssertNil(countsModel([("testing", 0), ("landed", 9), ("canceled", 4)]).busiestState)
        XCTAssertEqual(countsModel([("testing", 0)]).topBarMascot?.id, "all_clear")
        XCTAssertEqual(countsModel([("testing", 7)]).topBarMascotTooltip, "Most tasks: testing (7)")
    }

    func testTopBarDrawsTheBusiestStatesIllustration() {
        let model = countsModel([("testing", 7), ("developing", 3), ("landed", 40)])
        XCTAssertEqual(model.topBarMascot?.id, "testing")
        XCTAssertNotNil(Mascot.illustration("testing"))
        let theme = Theme(dark: false, scale: 1)
        let side = topBarMascotSide(illustration: theme.illustration, bar: 1000)
        XCTAssertEqual(side, theme.illustration, accuracy: 0.001)
        XCTAssertEqual(topBarMascotSide(illustration: 96, bar: 50), 50)
        XCTAssertEqual(topBarMascotMinSide, 48)
    }

    // The laid-out frames of the mascot and tiles at a width, from the bar's probe.
    private var probed: [String: CGRect] = [:]
    private func laidOut(width: CGFloat, attention: UInt32 = 3) {
        probed = [:]
        let view = NSHostingView(rootView: AnyView(
            TopBar(model: crowdedModel(attention: attention), onProbe: { [self] in probed = $0 })
                .environment(\.theme, Theme(dark: false, scale: 1))))
        view.frame = CGRect(x: 0, y: 0, width: width, height: 400)
        for _ in 0..<5 {
            view.layoutSubtreeIfNeeded()
            RunLoop.main.run(until: Date().addingTimeInterval(0.02))
        }
    }

    private var tileRows: Int { Set(probed.filter { $0.key.hasPrefix("tile:") }.map { $0.value.minY.rounded() }).count }

    func testMascotIsFullSizeWithRoomAndNeverUnder48AtTheMinimumWidth() {
        let theme = Theme(dark: false, scale: 1)
        laidOut(width: 2400)
        XCTAssertEqual(probed["mascot"]?.width ?? 0, min(theme.illustration, theme.tileHeight * 2 + theme.spacingSmall), accuracy: 0.5)
        XCTAssertEqual(tileRows, 1, "a wide bar keeps one tile row")
        for attention: UInt32 in [0, 3] {
            laidOut(width: 1000, attention: attention)
            XCTAssertGreaterThanOrEqual(probed["mascot"]?.width ?? 0, 47.5, "attention \(attention)")
            XCTAssertGreaterThanOrEqual(probed["mascot"]?.height ?? 0, 47.5, "attention \(attention)")
        }
    }

    func testNarrowBarWrapsTilesIntoTwoRowsWithAllTilesPresent() {
        laidOut(width: 1000)
        XCTAssertEqual(probed.keys.filter { $0.hasPrefix("tile:") }.count, 9)
        XCTAssertLessThanOrEqual(tileRows, 2)
        laidOut(width: 700)
        XCTAssertEqual(tileRows, 2)
        XCTAssertEqual(probed.keys.filter { $0.hasPrefix("tile:") }.count, 9)
        XCTAssertGreaterThanOrEqual(probed["mascot"]?.width ?? 0, 47.5)
    }
}
