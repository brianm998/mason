// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
@testable import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// Task 2733: the phone's LLM Providers page fits the screen's width with the page padding on both
/// sides, and the Mac header stays one row. Offscreen only: a hosting view never put in a window.
@MainActor
final class ProvidersPhoneFitTests: XCTestCase {
    private let theme = Theme(dark: false, scale: 1)

    private func model() -> MonitorModel {
        let m = MonitorModel()
        m.connected = true
        m.isOwner = true
        m.providerPolicy = "balanced"
        m.providerRouting = "preferred"
        var u = UsageView()
        u.providers = (1...3).map { i -> Mason_V1_ProviderStatus in
            var p = Mason_V1_ProviderStatus()
            p.name = "a-very-long-account-name-number-\(i)-for-the-phone"
            p.label = "A very long account label number \(i) with many words"
            p.adapterName = "claude"
            p.model = "claude-opus-4-with-an-extremely-long-model-name-\(i)"
            p.billing = "subscription"
            p.tier = "strong"
            p.availability = "accepting"
            return p
        }
        m.usage = u
        var row = TaskRow()
        row.id = 77
        row.title = "A task with a really quite long title that must wrap on a narrow phone screen"
        row.state = "waiting"
        row.whyWaiting = "waiting for a-very-long-account-name-number-1-for-the-phone limit to reset in 3 hours"
        var s = SidebarSection()
        s.state = "waiting"
        s.rows = [row]
        var sb = SidebarView()
        sb.sections = [s]
        m.sidebar = sb
        return m
    }

    private func probe(_ m: MonitorModel, compact: Bool, width: CGFloat, height: CGFloat) -> [String: CGRect] {
        var probed: [String: CGRect] = [:]
        let view = NSHostingView(rootView: AnyView(
            ProvidersPage(model: m, compact: compact, onProbe: { probed = $0 })
                .environment(\.theme, theme).frame(width: width, height: height)))
        view.frame = CGRect(x: 0, y: 0, width: width, height: height)
        for _ in 0..<8 {
            view.layoutSubtreeIfNeeded()
            RunLoop.main.run(until: Date().addingTimeInterval(0.03))
        }
        return probed
    }

    func testPhonePageFitsEverySizeWithSidePadding() {
        let pad = theme.spacingLarge
        for size in PhoneSnapshot.allSizes {
            let p = probe(model(), compact: true, width: size.width, height: size.height)
            for id in ["title", "policy", "policy-switch", "routing-picker", "add", "stepper", "wait:77"] {
                XCTAssertNotNil(p[id], "\(id) missing at \(size)")
            }
            XCTAssertEqual(p.keys.filter { $0.hasPrefix("card:") }.count, 3, "cards at \(size)")
            XCTAssertNotNil(p["stepper"], "the read-only total line is shown")
            for (id, f) in p {
                XCTAssertGreaterThanOrEqual(f.minX, pad - 0.5, "\(id) at \(size): \(f)")
                XCTAssertLessThanOrEqual(f.maxX, size.width - pad + 0.5, "\(id) at \(size): \(f)")
            }
        }
    }

    func testMacHeaderIsOneRow() {
        let p = probe(model(), compact: false, width: 1400, height: 800)
        let header = p["header"]
        XCTAssertNotNil(header)
        for id in ["title", "policy", "routing-picker", "add"] {
            guard let f = p[id] else { XCTFail("\(id) missing"); continue }
            XCTAssertGreaterThanOrEqual(f.minY, (header?.minY ?? 0) - 0.5, id)
            XCTAssertLessThanOrEqual(f.maxY, (header?.maxY ?? 0) + 0.5, id)
        }
    }

    /// One subscription account and two local ones, the second on another machine, with every
    /// live line and long words.
    static func mixed(_ m: MonitorModel) {
        var u = UsageView()
        u.providers = ["claude", "qwen", "marmot"].map { n -> Mason_V1_ProviderStatus in
            var p = Mason_V1_ProviderStatus()
            p.name = n; p.adapterName = "claude"; p.availability = "accepting"
            p.billing = n == "claude" ? "subscription" : "free"
            p.location = n == "claude" ? "remote" : "local"
            p.label = n == "claude" ? "Claude" : "A local model with a long label on \(n)"
            return p
        }
        m.usage = u
        var r = Mason_V1_CommandResult()
        r.id = "prov-live"; r.ok = true
        r.json = """
            {"providers":[
            {"name":"qwen","up":true,"atMs":"700000","hasModelLoaded":true,"modelLoaded":true,
             "hasRequestsRunning":true,"requestsRunning":1,"hasRequestsWaiting":true,"requestsWaiting":2,
             "hasGpu":true,"gpuPercent":70,"hasMachineGpu":true,"machineGpuPercent":72,
             "hasCpu":true,"cpuPercent":3,"cpuCoresUsed":1.1,"cores":36,
             "hasMemoryUsed":true,"memoryUsedBytes":"96636764160","hasMemoryMax":true,"memoryMaxBytes":"107374182400",
             "hasContext":true,"contextUsed":"53000","contextLimit":"200000",
             "hasLastGenerationTps":true,"lastGenerationTps":58,"hasPromptTps":true,"promptTps":650,
             "hasCacheShare":true,"cacheShare":0.86,"sharedWith":["marmot"],
             "points":[{"atMs":"400000","hasGpu":true,"gpuPercent":5},{"atMs":"700000","hasGpu":true,"gpuPercent":70}]},
            {"name":"marmot","up":false,"downReason":"no answer from http://a-rather-long-host-name.example.internal:11434 within one second",
             "notMeasuredReason":"on a-rather-long-host-name.example.internal, not measured from here"}]}
            """
        m.handleProviders(r)
    }

    /// The mixed page with the two local servers MASON can control: `qwen` in `state`, `marmot`
    /// stopped by the owner.
    static func controlled(_ m: MonitorModel, _ state: String) {
        mixed(m)
        m.isOwner = true
        var rows = ["qwen", "marmot"].compactMap { m.providerLive.slot($0).row }
        for i in rows.indices {
            rows[i].canControl = true
            rows[i].serverState = rows[i].name == "qwen" ? state : "stopped"
            rows[i].serverNote = rows[i].name == "marmot" ? "stopped by the owner"
                : state == "stopping" ? "stops when 1 session has ended" : state == "stopped" ? "stopped by the owner" : ""
            rows[i].sessionsRunning = state == "stopping" ? 1 : 0
        }
        var view = Mason_V1_ProviderLiveView()
        view.providers = rows
        var r = Mason_V1_CommandResult()
        r.id = "prov-live"; r.ok = true; r.json = (try? view.jsonString()) ?? ""
        m.handleProviders(r)
    }

    func testServerControlsFitThePhoneAndTheNarrowestCard() {
        let narrow = ProviderCardsLayout.column + 2 * theme.spacingLarge
        let sizes = PhoneSnapshot.allSizes.map { (true, $0.width) } + [(false, narrow)]
        for state in ["running", "stopped", "stopping"] {
            let m = model()
            Self.controlled(m, state)
            for (compact, width) in sizes {
                let p = probe(m, compact: compact, width: width, height: 3000)
                for name in ["qwen", "marmot"] {
                    for id in ["server:\(name)", "server-pause:\(name)", "live:\(name):server-note"] {
                        // A running server has no note.
                        if state == "running" && id == "live:qwen:server-note" { continue }
                        guard let f = p[id], let c = p["card:\(name)"] else { XCTFail("\(id) missing, \(state) \(width)"); continue }
                        XCTAssertGreaterThan(f.height, 0, "\(id), \(state) \(width)")
                        XCTAssertGreaterThanOrEqual(f.minX, c.minX - 0.5, "\(id), \(state) \(width)")
                        XCTAssertLessThanOrEqual(f.maxX, c.maxX + 0.5, "\(id), \(state) \(width)")
                    }
                }
                XCTAssertNil(p["server:claude"], "an account without can_control has no button")
            }
        }
    }

    private static let liveIds = ["state", "graph", "gpu", "shared", "cpu", "memory", "context", "speed", "waiting"]
        .map { "live:qwen:\($0)" } + ["live:marmot:state", "live:marmot:not-measured"]

    private func assertLiveLinesInsideCards(_ p: [String: CGRect], _ what: String) {
        for id in Self.liveIds {
            let card = id.hasPrefix("live:qwen:") ? p["card:qwen"] : p["card:marmot"]
            guard let f = p[id], let c = card else { XCTFail("\(id) missing, \(what)"); continue }
            XCTAssertGreaterThan(f.height, 0, "\(id), \(what)")
            XCTAssertGreaterThanOrEqual(f.minX, c.minX - 0.5, "\(id), \(what)")
            XCTAssertLessThanOrEqual(f.maxX, c.maxX + 0.5, "\(id), \(what)")
            XCTAssertLessThanOrEqual(f.maxY, c.maxY + 0.5, "\(id), \(what)")
        }
    }

    func testLocalCardsFitThePhoneAndTheNarrowestCard() {
        let m = model()
        Self.mixed(m)
        for size in PhoneSnapshot.allSizes {
            // Tall enough that every card is laid out.
            let p = probe(m, compact: true, width: size.width, height: 3000)
            assertLiveLinesInsideCards(p, "phone \(size.width)")
            for (id, f) in p where id.hasPrefix("card:") || id.hasPrefix("live:") {
                XCTAssertLessThanOrEqual(f.maxX, size.width - theme.spacingLarge + 0.5, "\(id) at \(size)")
            }
        }
        // One column of the Mac's fixed-width cards.
        let narrow = ProviderCardsLayout.column + 2 * theme.spacingLarge
        assertLiveLinesInsideCards(probe(m, compact: false, width: narrow, height: 3000), "narrowest Mac card")
    }

    /// The page asks while it is on screen and stops once it has gone; only local cards redraw.
    func testPageAsksWhileOnScreenAndStopsWhenGone() async throws {
        let m = model()
        Self.mixed(m)
        var asked = 0
        m.sender = { c in if c.raw.path == "/providers/live" { asked += 1 } }
        m.providerLiveInterval = .milliseconds(10)
        let view = NSHostingView(rootView: AnyView(
            ProvidersPage(model: m).environment(\.theme, theme).frame(width: 1100, height: 1500)))
        view.frame = CGRect(x: 0, y: 0, width: 1100, height: 1500)
        // Never ordered in: a window-less host runs no tasks.
        let window = NSWindow(contentRect: view.frame, styleMask: .borderless, backing: .buffered, defer: true)
        window.isReleasedWhenClosed = false
        window.contentView = view
        func waitUntil(_ what: String, _ f: () -> Bool) async throws {
            for _ in 0..<1500 {
                if f() { return }
                view.layoutSubtreeIfNeeded()
                try await Task.sleep(for: .milliseconds(20))
            }
            XCTFail("timed out waiting for \(what)")
        }
        try await waitUntil("the page to ask") { asked >= 2 }

        let before = ProviderFiguresView.evaluations
        var next = Mason_V1_ProviderLiveView()
        var row = try XCTUnwrap(m.providerLive.slot("qwen").row)
        row.requestsRunning = 3
        next.providers = [row, try XCTUnwrap(m.providerLive.slot("marmot").row)]
        var r = Mason_V1_CommandResult()
        r.id = "prov-live"; r.ok = true; r.json = try next.jsonString()
        m.handleProviders(r)
        try await waitUntil("the local card to redraw") {
            ProviderFiguresView.evaluations["qwen", default: 0] > before["qwen", default: 0]
        }
        XCTAssertEqual(ProviderFiguresView.evaluations["claude"], before["claude"])

        view.rootView = AnyView(Color.clear)
        // The page's following has ended, so nothing is left that could ask.
        try await waitUntil("a page that has gone to stop asking") { m.providerLiveFollowers == 0 }
        let after = asked
        m.visible = false
        m.visible = true
        XCTAssertEqual(asked, after)
    }
}
