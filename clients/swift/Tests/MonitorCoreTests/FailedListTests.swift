// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest

@testable import MonitorCore

/// Task #2986: the Failed page shows, for each failed task, what the task page shows first.
@MainActor
final class FailedListTests: XCTestCase {
    private func item(_ id: UInt64, card: Bool = false, diagnosing: Bool = false, actions: [String] = ["retry", "cancel"]) -> Mason_V1_AttentionItem {
        var i = Mason_V1_AttentionItem()
        var r = TaskRow()
        r.id = id; r.key = "#\(id)"; r.project = "mason"; r.title = "Task \(id)"; r.state = "failed"
        r.allowedActions = actions
        i.task = r
        i.failure = "tests red"
        i.diagnosing = diagnosing
        if card { i.card = .with { $0.ask = "Retry?"; $0.options = [.with { $0.label = "Yes" }] } }
        return i
    }

    func testFailedItemWithCardShowsCard() {
        XCTAssertEqual(FailedItemPage.choose(item(1, card: true, actions: ["answer", "retry"])), .card)
    }

    func testFailedItemDiagnosingShowsDiagnosing() {
        XCTAssertEqual(FailedItemPage.choose(item(2, diagnosing: true)), .diagnosing)
    }

    func testFailedItemWithoutCardShowsAllowedActions() {
        XCTAssertEqual(FailedItemPage.choose(item(3, actions: ["retry", "diagnose"])), .buttons(diagnose: true))
        XCTAssertEqual(FailedItemPage.choose(item(4)), .buttons(diagnose: false))
    }

    func testItemsFollowHomeFailedAndNotAttention() {
        var v = Mason_V1_View()
        v.home = .with { $0.failed = [item(5), item(6)] }
        var msg = Mason_V1_ServerMessage()
        msg.view = .with { $0.seq = 1; $0.view = v }
        let m = MonitorModel()
        m.connected = true
        m.apply(msg)
        XCTAssertEqual(m.failedItems.map(\.task.id), [5, 6])
        XCTAssertTrue(m.needsYouItems.isEmpty)
    }
}
