// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// Task #2488: the Needs you page drawn offscreen (ImageRenderer) as a list of questions.
@MainActor
final class NeedsYouListSnapshotTests: XCTestCase {
    private func model(items: [Mason_V1_AttentionItem]) -> MonitorModel {
        let m = MonitorModel()
        m.connected = true; m.isOwner = true
        var v = Mason_V1_View()
        v.home = .with { $0.attention = items }
        var msg = Mason_V1_ServerMessage()
        msg.view = .with { $0.seq = 1; $0.view = v }
        m.apply(msg)
        return m
    }

    private func item(_ id: UInt64, card: Bool) -> Mason_V1_AttentionItem {
        var i = Mason_V1_AttentionItem()
        var r = TaskRow()
        r.id = id; r.key = "#\(id)"; r.project = "mason"; r.title = "Task \(id)"; r.state = "needs_attention"
        i.task = r
        if card {
            i.card = .with { $0.ask = "Which way?"; $0.options = [.with { $0.label = "Option A"; $0.recommended = true }, .with { $0.label = "Option B" }] }
        } else {
            i.approval = .with { $0.kind = "protected"; $0.waitingFor = "approval"; $0.lines = ["a.toml"] }
        }
        return i
    }

    private func height(_ m: MonitorModel) -> Int {
        let v = NeedsYouList(model: m).environment(\.theme, Theme(dark: false, scale: 1)).frame(width: 700)
        let r = ImageRenderer(content: v)
        r.scale = 1
        return r.cgImage?.height ?? 0
    }

    func testListDrawsTheQuestionsInline() {
        let both = model(items: [item(1, card: true), item(2, card: false)])
        let one = model(items: [item(1, card: true)])
        let none = model(items: [])
        XCTAssertGreaterThan(height(both), height(one), "the approval is drawn below the card")
        XCTAssertGreaterThan(height(one), height(none), "the card's options are drawn")
        // Not tiles: no task cards for the page, and the rows are the home's questions.
        XCTAssertTrue(both.sectionRows("needs_attention").isEmpty)
        XCTAssertEqual(both.needsYouItems.count, 2)
    }
}
