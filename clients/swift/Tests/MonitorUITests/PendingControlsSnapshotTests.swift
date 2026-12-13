// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// Task #2580: the providers card's Pause/Resume button is disabled and says "Resuming…" while its
/// command is pending. Drawn offscreen (ImageRenderer).
@MainActor
final class PendingControlsSnapshotTests: XCTestCase {
    private func render<V: View>(_ v: V) -> [UInt8]? {
        let r = ImageRenderer(content: v.environment(\.theme, Theme(dark: false, scale: 1)))
        r.scale = 1
        guard let cg = r.cgImage, cg.width > 50, cg.height > 50 else { return nil }
        return NSBitmapImageRep(cgImage: cg).representation(using: .png, properties: [:]).map { [UInt8]($0) }
    }

    func testResumeButtonShowsResumingWhilePending() {
        let model = MonitorModel()
        model.connected = true
        model.isOwner = true
        var sent: [Mason_V1_Command] = []
        model.sender = { sent.append($0) }
        var p = Mason_V1_ProviderStatus()
        p.name = "claude"; p.adapterName = "claude"; p.billing = "subscription"; p.availability = "paused"
        let card = ProviderCard(p)
        let before = render(ProviderCardView(model: model, card: card))
        model.resumeProvider("claude")
        XCTAssertEqual(sent.count, 1)
        XCTAssertEqual(model.pendingLabel(kind: "provider", name: "claude"), "Resuming…")
        let after = render(ProviderCardView(model: model, card: card))
        XCTAssertNotNil(before)
        XCTAssertNotNil(after)
        XCTAssertNotEqual(before, after, "the button did not change while pending")
    }
}
