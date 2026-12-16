// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// Task #2845: the canvas builds cards only for the nodes in view; equal card values are equal.
@MainActor
final class GraphCardCullingTests: XCTestCase {
    private let theme = Theme(dark: false, scale: 1)

    private func graph(_ n: Int) -> TaskGraphView {
        var v = TaskGraphView()
        for i in 0..<n {
            var node = Mason_V1_GraphNode()
            node.id = UInt64(i + 1); node.key = "#\(i + 1)"; node.title = "a task"; node.project = "mason"
            node.slot = UInt32(i / 5); node.lane = UInt32(i % 5); node.status = "running"
            v.nodes.append(node)
        }
        var z = Mason_V1_GraphZone(); z.title = "Developing"; z.firstSlot = 0; z.lastSlot = UInt32(n / 5); z.count = UInt32(n)
        v.zones = [z]
        return v
    }

    func testOnlyNodesInTheVisibleRectGetACard() {
        let g = graph(300)
        let geo = TaskGraphGeometry(g, vertical: false, textZoom: 1, size: .s)
        let visible = CGRect(x: 0, y: 0, width: 600, height: 400)
        let expected = TaskGraphCanvas.cardsToBuild(g.nodes, geometry: geo, visible: visible)
        XCTAssertGreaterThan(expected.count, 0)
        XCTAssertLessThan(expected.count, 100)
        XCTAssertEqual(TaskGraphCanvas.cardsToBuild(g.nodes, geometry: geo, visible: nil).count, 300)

        GraphCardBuilds.n = 0
        let canvas = TaskGraphCanvas(model: nil, graph: g, size: .s, visible: visible).environment(\.theme, theme)
        let r = ImageRenderer(content: canvas)
        r.scale = 1
        XCTAssertNotNil(r.cgImage)
        XCTAssertEqual(GraphCardBuilds.n, expected.count)
    }

    func testCardValueIgnoresAnUnrelatedPush() {
        var n = Mason_V1_GraphNode(); n.id = 7; n.key = "#7"
        var c = Mason_V1_ProgressCell(); c.label = "x"
        let a = GraphCardValue(node: n, cells: [c], size: .s)
        XCTAssertEqual(a, GraphCardValue(node: n, cells: [c], size: .s))
        XCTAssertNotEqual(a, GraphCardValue(node: n, cells: [], size: .s))
        XCTAssertNotEqual(a, GraphCardValue(node: n, cells: [c], size: .m))
    }
}
