// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// Task #2209: a graph card in each badge state, drawn offscreen (ImageRenderer).
@MainActor
final class TaskBadgeRenderTests: XCTestCase {
    private let theme = Theme(dark: false, scale: 1)

    private func node(kind: String?, level: String = "warn", also: [String] = []) -> Mason_V1_GraphNode {
        var n = Mason_V1_GraphNode()
        n.id = 1; n.key = "#1"; n.title = "task"; n.project = "web"; n.status = "running"; n.statusText = "running"
        if let kind {
            var b = Mason_V1_TaskBadge(); b.kind = kind; b.level = level; b.text = "t"; b.also = also
            n.badge = b
        }
        return n
    }

    private func render(_ n: Mason_V1_GraphNode) -> NSBitmapImageRep? {
        let card = TaskGraphCard(node: n).padding(10)
        let r = ImageRenderer(content: card.environment(\.theme, theme))
        r.scale = 1
        guard let cg = r.cgImage else { return nil }
        return NSBitmapImageRep(cgImage: cg)
    }

    func testEveryStateRendersAndABadgeChangesTheCorner() throws {
        let plain = try XCTUnwrap(render(node(kind: nil)))
        let w = plain.pixelsWide
        func corner(_ r: NSBitmapImageRep) -> [CGFloat] {
            let c = r.colorAt(x: w - 10, y: 10)?.usingColorSpace(.sRGB)
            return [c?.redComponent ?? -1, c?.greenComponent ?? -1, c?.blueComponent ?? -1]
        }
        let base = corner(plain)
        for (k, l, also) in [("quiet", "warn", []), ("waiting_long", "warn", []), ("slow", "warn", []),
                             ("circling", "act", []), ("needs_you", "act", []), ("held", "info", []),
                             ("slow", "warn", ["quiet"])] as [(String, String, [String])] {
            let rep = try XCTUnwrap(render(node(kind: k, level: l, also: also)), k)
            XCTAssertNotEqual(corner(rep), base, "\(k) draws in the corner")
        }
    }
}
