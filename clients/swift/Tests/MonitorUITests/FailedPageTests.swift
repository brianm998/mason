// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// Task #2986: the Failed page draws a failed task's decision card inline, offscreen
/// (ImageRenderer; nothing is put on screen). A card adds height over the same item without one.
@MainActor
final class FailedPageTests: XCTestCase {
    private func item(card: Bool) -> Mason_V1_AttentionItem {
        var i = Mason_V1_AttentionItem()
        var r = TaskRow()
        r.id = 5; r.key = "#5"; r.project = "mason"; r.title = "Task 5"; r.state = "failed"
        r.allowedActions = card ? ["answer", "retry", "cancel"] : ["retry", "cancel"]
        i.task = r
        i.failure = "tests red"
        if card {
            i.card = .with {
                $0.ask = "Retry the task?"
                $0.options = [.with { $0.label = "Retry" }, .with { $0.label = "Cancel it" }]
            }
        }
        return i
    }

    private func height(_ items: [Mason_V1_AttentionItem]) -> Int {
        let v = VStack(alignment: .leading) { FailedQuestions(model: MonitorModel(), items: items) }
            .environment(\.theme, Theme(dark: false, scale: 1)).frame(width: 700)
        let r = ImageRenderer(content: v)
        r.scale = 1
        return r.cgImage?.height ?? 0
    }

    func testFailedPageRendersDecisionCardInline() {
        XCTAssertGreaterThan(height([item(card: true)]), height([item(card: false)]))
    }
}
