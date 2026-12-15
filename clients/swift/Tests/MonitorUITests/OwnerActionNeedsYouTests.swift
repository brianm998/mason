// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// Task #2712: Needs you draws an owner-action task's open steps and an Open checklist button,
/// offscreen (ImageRenderer; nothing is put on screen). The text and the button identifier are
/// in `OwnerActionNeedView`; the render shows the block adds height and an item without it adds none.
@MainActor
final class OwnerActionNeedsYouTests: XCTestCase {
    private func item(_ id: UInt64, owner: Bool) -> Mason_V1_AttentionItem {
        var i = Mason_V1_AttentionItem()
        var r = TaskRow()
        r.id = id; r.key = "#\(id)"; r.project = "mason"; r.title = "Task \(id)"; r.state = "needs_attention"
        i.task = r
        if owner {
            i.ownerAction = .with { $0.summary = "Ship it"; $0.done = 1; $0.total = 3; $0.name = "Upload build"; $0.kind = "manual"; $0.how = "In App Store Connect" }
        }
        return i
    }

    private func height(_ items: [Mason_V1_AttentionItem]) -> Int {
        let v = VStack(alignment: .leading) { NeedsYouQuestions(model: MonitorModel(), items: items) }
            .environment(\.theme, Theme(dark: false, scale: 1)).frame(width: 700)
        let r = ImageRenderer(content: v)
        r.scale = 1
        return r.cgImage?.height ?? 0
    }

    func testAnOwnerActionItemDrawsItsStepsBlock() {
        XCTAssertTrue(item(5, owner: true).hasOwnerAction)
        XCTAssertFalse(item(5, owner: false).hasOwnerAction)
        XCTAssertGreaterThan(height([item(5, owner: true)]), height([item(5, owner: false)]))
    }
}
