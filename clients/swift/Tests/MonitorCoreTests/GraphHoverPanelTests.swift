// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest

@testable import MonitorCore

/// Task #2144: the text of the task graph's hover panel.
@MainActor
final class GraphHoverPanelTests: XCTestCase {
    private func node(status: String = "running", needs: [UInt64] = []) -> Mason_V1_GraphNode {
        var n = Mason_V1_GraphNode()
        n.id = 7; n.key = "#7"; n.project = "mason"; n.title = "A title"; n.summary = "About it"
        n.status = status; n.statusText = "in test"
        n.needs = needs.map { id in
            var d = Mason_V1_GraphNeed(); d.id = id; d.key = "#\(id)"; d.title = "Need \(id)"; d.state = "queued"; return d
        }
        return n
    }

    func testHeaderAndStatusWords() {
        XCTAssertEqual(GraphHoverPanel(node()).header, "#7 · mason")
        for (s, w) in [("running", "Running"), ("waiting", "Waiting"), ("problem", "Problem"), ("done", "Done")] {
            XCTAssertEqual(GraphHoverPanel(node(status: s)).statusWord, w)
        }
    }

    func testNeedsInOrderWithIds() {
        let p = GraphHoverPanel(node(needs: [9, 3]))
        XCTAssertEqual(p.needs.map(\.line), ["#9 Need 9", "#3 Need 3"])
        XCTAssertEqual(p.needs.map(\.id), [9, 3])
        XCTAssertEqual(p.needsSpoken, "needs #9, #3")
        XCTAssertTrue(p.accessibilityLabel(key: "#7").contains("Running"))
    }

    func testNoNeeds() {
        let p = GraphHoverPanel(node())
        XCTAssertTrue(p.needs.isEmpty)
        XCTAssertEqual(GraphHoverPanel.needsNothing, "Needs nothing")
        XCTAssertEqual(p.needsSpoken, "")
    }

    func testActivatingANeedGoesToItsTask() {
        let m = MonitorModel()
        let p = GraphHoverPanel(node(needs: [9]))
        m.go(p.needs[0].destination)
        XCTAssertEqual(m.page, .task(9))
    }
}
