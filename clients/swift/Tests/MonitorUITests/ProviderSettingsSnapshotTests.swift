// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// The Provider settings dialog drawn offscreen (ImageRenderer; nothing is put on screen).
@MainActor
final class ProviderSettingsSnapshotTests: XCTestCase {
    private func render<V: View>(_ v: V, width: CGFloat) -> [UInt8]? {
        let r = ImageRenderer(content: v.frame(width: width, height: 900).environment(\.theme, Theme(dark: false, scale: 1)))
        r.scale = 1
        guard let cg = r.cgImage, cg.width > 50, cg.height > 50 else { return nil }
        return NSBitmapImageRep(cgImage: cg).representation(using: .png, properties: [:]).map { [UInt8]($0) }
    }

    private func model(overrides: Bool) -> MonitorModel {
        let m = MonitorModel()
        m.isOwner = true
        m.connected = true
        var p = Mason_V1_ProviderStatus()
        p.name = "claude"; p.adapterName = "claude"; p.billing = "subscription"; p.availability = "accepting"
        var u = Mason_V1_UsageView()
        u.providers = [p]
        var v = Mason_V1_View(); v.body = .usage(u)
        var vu = Mason_V1_ViewUpdate(); vu.view = v
        var sm = Mason_V1_ServerMessage(); sm.view = vu
        m.apply(sm)
        var view = sampleView()
        if overrides {
            var o = Mason_V1_ProviderModelOverride()
            o.project = "star"; o.model = "sonnet"
            view.rows[2].overrides = [o]
            view.rows[3].idle = true
        }
        m.providerModels["claude"] = view
        m.providerSettingsAccount = "claude"
        return m
    }

    private func sampleView() -> Mason_V1_ProviderModelsView {
        var v = Mason_V1_ProviderModelsView()
        v.account = "claude"; v.adapter = "claude"; v.shared = true; v.sharedText = "shared by every claude account"
        func opt(_ m: String, _ n: String) -> Mason_V1_ProviderModelOption {
            var o = Mason_V1_ProviderModelOption()
            o.model = m; o.name = n
            return o
        }
        v.models = [opt("opus", "Opus"), opt("sonnet", "Sonnet"), opt("haiku", "Haiku")]
        func row(_ t: String, _ l: String, _ m: String) -> Mason_V1_ProviderModelRow {
            var r = Mason_V1_ProviderModelRow()
            r.tier = t; r.level = l; r.model = m; r.source = "built-in"
            return r
        }
        v.rows = [row("repeat_diagnose", "", "opus"), row("strong", "high", "opus"), row("deep", "high", "opus"),
                  row("deep", "low", "sonnet"), row("light", "low", "haiku"), row("diagnose", "", "opus")]
        return v
    }

    func testDialogSnapshotMacWidth() {
        XCTAssertNotNil(render(ProviderSettingsDialog(model: model(overrides: false), compact: false), width: 760))
        // The list itself (a ScrollView draws nothing offscreen) shows the override and the dimmed row.
        func list(_ o: Bool) -> [UInt8]? {
            let m = model(overrides: o)
            return render(ProviderModelsList(model: m, view: m.providerModels["claude"]!, compact: false), width: 760)
        }
        let plain = list(false)
        XCTAssertNotNil(plain)
        XCTAssertNotEqual(plain, list(true), "an override and a dimmed row change the picture")
    }

    func testDialogSnapshotPhoneWidth() {
        let img = render(ProviderSettingsDialog(model: model(overrides: true), compact: true), width: 390)
        XCTAssertNotNil(img)
    }
}
