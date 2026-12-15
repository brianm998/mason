// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest

@testable import MonitorCore

/// Task #2488: the Needs you page's rows are the home's attention items, in order.
@MainActor
final class NeedsYouListTests: XCTestCase {
    private func item(_ id: UInt64) -> Mason_V1_AttentionItem {
        var i = Mason_V1_AttentionItem()
        var r = TaskRow()
        r.id = id; r.key = "#\(id)"; r.project = "mason"; r.title = "Task \(id)"; r.state = "needs_attention"
        i.task = r
        i.card = .with { $0.ask = "Which?"; $0.options = [.with { $0.label = "One" }] }
        return i
    }

    private func home(_ ids: [UInt64]) -> Mason_V1_ServerMessage {
        var v = Mason_V1_View()
        v.home = .with { $0.attention = ids.map(item) }
        var msg = Mason_V1_ServerMessage()
        msg.view = .with { $0.seq = 1; $0.view = v }
        return msg
    }

    func testRowsFollowAttentionOrderAndDropAnAnsweredTask() {
        let m = MonitorModel()
        m.connected = true
        m.apply(home([7, 3, 9]))
        XCTAssertEqual(m.needsYouItems.map(\.task.id), [7, 3, 9])
        var v = home([7, 9])
        v.view.seq = 2
        m.apply(v)
        XCTAssertEqual(m.needsYouItems.map(\.task.id), [7, 9])
    }

    func testNoHomeMeansNoQuestions() {
        XCTAssertTrue(MonitorModel().needsYouItems.isEmpty)
    }

    func testOwnerActionBlockSurvivesDecoding() {
        var it = item(7)
        it.ownerAction = .with { $0.done = 2; $0.total = 4; $0.name = "Upload"; $0.kind = "manual"; $0.how = "ASC" }
        var v = Mason_V1_View()
        v.home = .with { $0.attention = [it, item(8)] }
        var msg = Mason_V1_ServerMessage()
        msg.view = .with { $0.seq = 1; $0.view = v }
        let m = MonitorModel()
        m.connected = true
        m.apply(msg)
        let got = m.needsYouItems
        XCTAssertEqual(got.count, 2)
        XCTAssertTrue(got[0].hasOwnerAction)
        XCTAssertEqual([got[0].ownerAction.done, got[0].ownerAction.total], [2, 4])
        XCTAssertFalse(got[1].hasOwnerAction)
    }
}
