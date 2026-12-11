// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// s2355: the iOS Settings screen and the connection pill render offscreen.
@MainActor
final class IOSSettingsTests: XCTestCase {
    private func screen(owner: Bool) -> some View {
        let model = MonitorModel()
        model.isOwner = owner
        let rec = PairedRecord(host: "m.local", port: 7777, fingerprint: String(repeating: "ab", count: 16), role: owner ? "owner" : "viewer")
        return IOSSettingsScreen(model: model, record: rec, forget: {}) { Text("Notifications") }
            .frame(width: 390, height: 900)
    }

    func testRendersForOwnerAndViewer() {
        XCTAssertNotNil(ImageRenderer(content: screen(owner: true)).cgImage)
        XCTAssertNotNil(ImageRenderer(content: screen(owner: false)).cgImage)
    }

    func testPillStatesRender() {
        for (connected, link) in [(true, nil), (false, nil), (false, Optional(LinkStatus.unreachable(instance: "x", tried: ["a"])))] {
            let model = MonitorModel()
            model.connected = connected
            model.linkStatus = link
            XCTAssertNotNil(ImageRenderer(content: ConnectionPillView(model: model).frame(width: 220, height: 40)).cgImage)
        }
    }
}
