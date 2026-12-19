// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// Task #2756: the board layout drawn offscreen (ImageRenderer; nothing is put on screen).
@MainActor
final class TaskGraphBoardSnapshotTests: XCTestCase {
    private let theme = Theme(dark: false, scale: 1)

    private func group(_ label: String, _ a: UInt32, _ b: UInt32, kind: String, projects: [String]) -> Mason_V1_GraphGroup {
        var g = Mason_V1_GraphGroup()
        g.label = label; g.firstLane = a; g.lastLane = b; g.kind = kind; g.projects = projects; g.count = 4
        return g
    }

    /// Two clusters and one pool; the first cluster spans two projects.
    private func board() -> TaskGraphView {
        var v = TaskGraphView()
        v.layout = "board"
        v.groups = [group("#10 · 4", 0, 1, kind: "cluster", projects: ["mason", "star"]),
                    group("#40 · 2", 2, 2, kind: "cluster", projects: ["mason"]),
                    group("mason", 3, 3, kind: "pool", projects: ["mason"])]
        var id: UInt64 = 1
        for lane in UInt32(0)...3 {
            for slot in UInt32(0)..<3 {
                var n = Mason_V1_GraphNode()
                n.id = id; n.key = "#\(id)"; n.title = "task \(id)"; n.project = "mason"; n.slot = slot; n.lane = lane
                n.status = "waiting"; n.statusText = "waiting"
                v.nodes.append(n); id += 1
            }
        }
        var z = Mason_V1_GraphZone(); z.title = "Queued"; z.state = "queued"; z.firstSlot = 0; z.lastSlot = 2; z.count = 12
        v.zones = [z]
        return v
    }

    private func render<V: View>(_ v: V) -> NSBitmapImageRep? {
        let r = ImageRenderer(content: v.environment(\.theme, theme))
        r.scale = 1
        guard let cg = r.cgImage else { return nil }
        return NSBitmapImageRep(cgImage: cg)
    }

    private func inked(_ rep: NSBitmapImageRep, _ r: CGRect) -> Bool {
        for x in stride(from: Int(r.minX), to: Int(r.maxX), by: 1) {
            for y in stride(from: Int(r.minY), to: Int(r.maxY), by: 1) {
                guard let c = rep.colorAt(x: x, y: y)?.usingColorSpace(.sRGB) else { continue }
                if c.redComponent < 0.9 || c.greenComponent < 0.9 || c.blueComponent < 0.9 { return true }
            }
        }
        return false
    }

    func testBoardDrawsGroupLabelsAndSeparatorsInBothOrientations() throws {
        let v = board()
        for vertical in [false, true] {
            let g = TaskGraphGeometry(v, vertical: vertical, textZoom: theme.scale, size: .s)
            let rep = try XCTUnwrap(render(TaskGraphCanvas(graph: v, vertical: vertical).background(Color.white)))
            XCTAssertEqual(CGFloat(rep.pixelsWide), g.canvasSize.width.rounded(.up), accuracy: 1)
            XCTAssertEqual(CGFloat(rep.pixelsHigh), g.canvasSize.height.rounded(.up), accuracy: 1)
            for grp in v.groups {
                XCTAssertTrue(inked(rep, g.groupLabelRect(firstLane: Int(grp.firstLane), lastLane: Int(grp.lastLane))),
                              "label \(grp.label) vertical=\(vertical)")
            }
            let second = Int(v.groups[1].firstLane)
            let probe = vertical
                ? CGRect(x: g.groupSeparatorX(firstLane: second) - 1, y: g.canvasSize.height - 12, width: 3, height: 4)
                : CGRect(x: g.canvasSize.width - 12, y: g.groupSeparatorY(firstLane: second) - 1, width: 4, height: 3)
            XCTAssertTrue(inked(rep, probe), "separator vertical=\(vertical)")
        }
    }

    func testBoardDrawsBandLabelsOutsideGroupLabelsAndAStrongBandRule() throws {
        var v = board()
        var a = Mason_V1_GraphBand(); a.priority = "high"; a.firstLane = 0; a.lastLane = v.groups[1].lastLane
        var b = Mason_V1_GraphBand(); b.priority = "normal"; b.firstLane = v.groups[2].firstLane; b.lastLane = v.groups[2].lastLane
        v.bands = [a, b]
        for vertical in [false, true] {
            let g = TaskGraphGeometry(v, vertical: vertical, textZoom: theme.scale, size: .s)
            let rep = try XCTUnwrap(render(TaskGraphCanvas(graph: v, vertical: vertical).background(Color.white)))
            for band in v.bands {
                XCTAssertTrue(inked(rep, g.bandLabelRect(firstLane: Int(band.firstLane), lastLane: Int(band.lastLane))),
                              "band \(band.priority) vertical=\(vertical)")
            }
            let rule = g.bandRuleRect(firstLane: Int(b.firstLane))
            XCTAssertTrue(inked(rep, CGRect(x: rule.midX - 1, y: rule.midY - 1, width: 2, height: 2).intersection(rule)),
                          "band rule vertical=\(vertical)")
        }
    }

    func testGroupTitles() {
        let v = board()
        XCTAssertEqual(groupTitle(v.groups[0]), "#10 · 4\nmason, star")
        XCTAssertEqual(groupTitle(v.groups[1]), "#40 · 2")
        XCTAssertEqual(groupTitle(v.groups[2]), "No dependencies · mason")
    }

    func testTimelineViewDrawsNoGroupLabels() throws {
        var v = board()
        v.groups = []; v.layout = "timeline"
        var b = Mason_V1_GraphBand(); b.priority = "high"; b.firstLane = 0; b.lastLane = 3
        v.bands = [b]
        let g = TaskGraphGeometry(v, size: .s)
        XCTAssertEqual(g.gutter, TaskGraphGeometry.bandGutterWidth)
        let rep = try XCTUnwrap(render(TaskGraphCanvas(graph: v).background(Color.white)))
        XCTAssertTrue(inked(rep, g.bandLabelRect(firstLane: 0)))
    }
}
