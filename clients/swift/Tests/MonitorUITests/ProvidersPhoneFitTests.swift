// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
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
}
