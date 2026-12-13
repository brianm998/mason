// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// #2497: the approval card, the confirmation and Settings > Approvals drawn offscreen
/// (ImageRenderer; nothing is put on screen). When `STANDING_SNAPSHOT_DIR` names a folder the
/// pictures are written there.
@MainActor
final class StandingApprovalSnapshotTests: XCTestCase {
    private func owner() -> MonitorModel {
        let m = MonitorModel()
        m.sender = { _ in }
        var w = Mason_V1_ServerMessage()
        w.welcome = .with { $0.protocol = 2; $0.owner = true }
        m.apply(w)
        return m
    }

    private func render<V: View>(_ v: V, name: String, width: CGFloat = 560) -> [UInt8]? {
        let content = v.environment(\.theme, Theme(dark: false, scale: 1)).environment(\.colorScheme, .light)
            .padding(16).frame(width: width, alignment: .leading).background(Color.white)
        let r = ImageRenderer(content: content)
        r.scale = 2
        guard let cg = r.cgImage, cg.width > 100, cg.height > 40,
              let png = NSBitmapImageRep(cgImage: cg).representation(using: .png, properties: [:])
        else { return nil }
        if let dir = ProcessInfo.processInfo.environment["STANDING_SNAPSHOT_DIR"] {
            try? FileManager.default.createDirectory(atPath: dir, withIntermediateDirectories: true)
            try? png.write(to: URL(fileURLWithPath: dir).appendingPathComponent("\(name).png"))
        }
        return [UInt8](png)
    }

    private func approval(weakening: Bool) -> Mason_V1_Approval {
        var a = Mason_V1_Approval()
        a.kind = "hold"
        a.waitingFor = "Your approval of a change to MASON's own rules"
        a.diffHash = "abc123"
        a.lines = weakening
            ? ["touches crates/daemon/src/protect.rs (a gate file)", "removed assertion at crates/x/tests/m.rs:3 (assert_eq)"]
            : ["touches crates/daemon/src/protect.rs (a gate file)"]
        return a
    }

    func testTheCardRendersWithAndWithoutTheButton() {
        let m = owner()
        XCTAssertNotNil(render(ApprovalView(model: m, task: 7, approval: approval(weakening: false), project: "mason"), name: "card-always-allow"))
        XCTAssertNotNil(render(ApprovalView(model: m, task: 7, approval: approval(weakening: true), project: "mason"), name: "card-weakening"))
    }

    func testTheConfirmationRenders() {
        let text = StandingAsk(project: "mason", duration: .hours4).confirmText(nowMs: 1_797_069_600_000, zone: TimeZone(identifier: "UTC")!)
        XCTAssertNotNil(render(StandingConfirmCard(text: text), name: "confirm-dialog", width: 420))
    }

    func testSettingsRowsRenderWithAndWithoutAGrant() {
        let m = owner()
        m.standingApprovals = [StandingApproval(project: "mason", by: "brian", at: 0, expiresAt: 7_800_000)]
        XCTAssertNotNil(render(StandingRow(model: m, grant: m.standingApprovals[0], nowMs: 0), name: "settings-row-on"))
        XCTAssertNotNil(render(StandingNotice(model: m), name: "notice-on"))
    }
}
