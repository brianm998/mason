// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// Task #2144: the graph hover panel drawn offscreen (ImageRenderer; nothing is put on screen).
@MainActor
final class GraphHoverPanelSnapshotTests: XCTestCase {
    private let theme = Theme(dark: false, scale: 1)

    private func node(title: String, needs: [UInt64]) -> Mason_V1_GraphNode {
        var n = Mason_V1_GraphNode()
        n.id = 7; n.key = "#7"; n.project = "mason"; n.title = title; n.status = "waiting"; n.statusText = "waits for #9"
        n.needs = needs.map { id in
            var d = Mason_V1_GraphNeed(); d.id = id; d.key = "#\(id)"; d.title = "Need \(id)"; d.state = "queued"; return d
        }
        return n
    }

    private func size(_ n: Mason_V1_GraphNode) -> CGSize? {
        let r = ImageRenderer(content: GraphHoverPanelView(panel: GraphHoverPanel(n)).environment(\.theme, theme))
        r.scale = 1
        guard let cg = r.cgImage else { return nil }
        return CGSize(width: cg.width, height: cg.height)
    }

    func testPanelIsBoundedInWidthAndGrowsInHeight() throws {
        let short = try XCTUnwrap(size(node(title: "Short", needs: [9, 3])))
        let long = try XCTUnwrap(size(node(title: String(repeating: "A very long title ", count: 20), needs: [9, 3])))
        XCTAssertLessThanOrEqual(short.width, GraphHoverPanelView.width + 1)
        XCTAssertLessThanOrEqual(long.width, GraphHoverPanelView.width + 1)
        XCTAssertGreaterThan(long.height, short.height)
    }

    func testOneLinkButtonPerNeed() {
        let p = GraphHoverPanel(node(title: "T", needs: [9, 3]))
        XCTAssertEqual(p.needs.map { "graph:need:\($0.id)" }, ["graph:need:9", "graph:need:3"])
    }
}
