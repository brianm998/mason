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
}
