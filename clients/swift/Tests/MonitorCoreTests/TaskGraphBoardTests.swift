// SPDX-License-Identifier: GPL-3.0-or-later

import CoreGraphics
import MasonProtocol
import XCTest

@testable import MonitorCore

/// Task #2756: the board layout's geometry (groups as strips of lanes) and its subscription field.
final class TaskGraphBoardTests: XCTestCase {
    private func group(_ label: String, _ a: UInt32, _ b: UInt32, kind: String, projects: [String]) -> Mason_V1_GraphGroup {
        var g = Mason_V1_GraphGroup()
        g.label = label; g.firstLane = a; g.lastLane = b; g.kind = kind; g.projects = projects; g.count = (b - a + 1) * 4
        return g
    }

    /// The 131-task shape: two clusters and one pool, 16 slots wide, 4 + 3 + 8 lanes, no bands.
    private func board() -> TaskGraphView {
        var v = TaskGraphView()
        v.layout = "board"
        v.groups = [group("#10 · 16", 0, 3, kind: "cluster", projects: ["mason", "star"]),
                    group("#40 · 9", 4, 6, kind: "cluster", projects: ["mason"]),
                    group("mason", 7, 14, kind: "pool", projects: ["mason"])]
        var id: UInt64 = 1
        for lane in UInt32(0)...14 {
            for slot in UInt32(0)..<16 where (slot + lane) % 3 != 0 {
                var n = Mason_V1_GraphNode()
                n.id = id; n.key = "#\(id)"; n.slot = slot; n.lane = lane; n.status = "waiting"
                v.nodes.append(n); id += 1
            }
        }
        return v
    }

    func testBoardIsAtMostSixteenSlotsWidePlusTheGutter() {
        let g = TaskGraphGeometry(board())
        XCTAssertEqual(g.slotCount, 16)
        XCTAssertEqual(g.laneCount, 15)
        XCTAssertEqual(g.gutter, TaskGraphGeometry.groupGutterWidth)
        let maxWidth = TaskGraphGeometry.margin * 2 + g.gutter + 16 * g.slotStep
        XCTAssertLessThanOrEqual(g.canvasSize.width, maxWidth)
    }

    func testEveryGroupLabelSitsBesideItsFirstLane() {
        let v = board()
        for horizontal in [true, false] {
            let g = TaskGraphGeometry(v, vertical: !horizontal)
            for grp in v.groups {
                let r = g.groupLabelRect(firstLane: Int(grp.firstLane), lastLane: Int(grp.lastLane))
                let first = g.cardRect(slot: 0, lane: Int(grp.firstLane))
                if horizontal {
                    XCTAssertEqual(r.minY, first.minY)
                    XCTAssertLessThanOrEqual(r.maxX, first.minX)
                } else {
                    XCTAssertEqual(r.minX, first.minX)
                    XCTAssertLessThanOrEqual(r.maxY, first.minY)
                }
            }
        }
    }

    func testNoGroupSeparatorCrossesACard() {
        let v = board()
        for vertical in [false, true] {
            let g = TaskGraphGeometry(v, vertical: vertical)
            let cards = v.nodes.map { g.cardRect($0) }
            for grp in v.groups.dropFirst() {
                let lane = Int(grp.firstLane)
                let line = vertical
                    ? CGRect(x: g.groupSeparatorX(firstLane: lane), y: 0, width: 1, height: g.canvasSize.height)
                    : CGRect(x: 0, y: g.groupSeparatorY(firstLane: lane), width: g.canvasSize.width, height: 1)
                XCTAssertFalse(cards.contains { $0.intersects(line) }, "separator of lane \(lane) crosses a card")
            }
        }
    }

    /// The board with two priority bands over its three strips.
    private func bandedBoard() -> TaskGraphView {
        var v = board()
        var a = Mason_V1_GraphBand(); a.priority = "high"; a.firstLane = 0; a.lastLane = 6; a.count = 25
        var b = Mason_V1_GraphBand(); b.priority = "normal"; b.firstLane = 7; b.lastLane = 14; b.count = 32
        v.bands = [a, b]
        return v
    }

    func testBandLabelsSitOutsideGroupLabels() {
        let v = bandedBoard()
        for vertical in [false, true] {
            let g = TaskGraphGeometry(v, vertical: vertical)
            XCTAssertGreaterThan(g.gutter, g.groupLabelExtent)
            for b in v.bands {
                let br = g.bandLabelRect(firstLane: Int(b.firstLane), lastLane: Int(b.lastLane))
                for grp in v.groups where grp.firstLane >= b.firstLane && grp.lastLane <= b.lastLane {
                    let gr = g.groupLabelRect(firstLane: Int(grp.firstLane), lastLane: Int(grp.lastLane))
                    if vertical {
                        XCTAssertLessThanOrEqual(br.maxY, gr.minY)
                    } else {
                        XCTAssertLessThanOrEqual(br.maxX, gr.minX)
                    }
                }
            }
        }
    }

    func testBandRulesSpanTheGutterAndGroupRulesDoNot() {
        let v = bandedBoard()
        for vertical in [false, true] {
            let g = TaskGraphGeometry(v, vertical: vertical)
            let band = g.bandRuleRect(firstLane: 7)
            let group = g.groupRuleRect(firstLane: 4)
            XCTAssertGreaterThan(g.bandRuleRect(firstLane: 7).width * g.bandRuleRect(firstLane: 7).height, 0)
            if vertical {
                XCTAssertEqual(band.minY, TaskGraphGeometry.margin)
                XCTAssertGreaterThan(group.minY, band.minY)
                XCTAssertLessThan(group.height, band.height)
                XCTAssertGreaterThan(band.width, group.width)
            } else {
                XCTAssertEqual(band.minX, TaskGraphGeometry.margin)
                XCTAssertGreaterThan(group.minX, band.minX)
                XCTAssertLessThan(group.width, band.width)
                XCTAssertGreaterThan(band.height, group.height)
            }
        }
    }

    func testTimelineGeometryIsUnchanged() {
        var v = TaskGraphView()
        var n = Mason_V1_GraphNode(); n.id = 1; n.slot = 2; n.lane = 1
        v.nodes = [n]
        var b = Mason_V1_GraphBand(); b.priority = "high"; b.firstLane = 0; b.lastLane = 1
        v.bands = [b]; v.layout = "timeline"
        let g = TaskGraphGeometry(v)
        XCTAssertEqual(g.gutter, TaskGraphGeometry.bandGutterWidth)
        XCTAssertEqual(TaskGraphGeometry(v, vertical: true).gutter, TaskGraphGeometry.bandHeaderHeight)
        v.bands = []
        XCTAssertEqual(TaskGraphGeometry(v).gutter, 0)
    }

    @MainActor
    func testSubscribeSendsTheChosenLayoutOnlyFromTheGraphPage() {
        let m = MonitorModel()
        m.go(.graph)
        XCTAssertEqual(m.taskGraphLayout, .auto)
        XCTAssertEqual(MonitorConnection.subscribe(for: m).graphLayout, "auto")
        m.setTaskGraphLayout(.board)
        XCTAssertEqual(MonitorConnection.subscribe(for: m).graphLayout, "board")
        m.setTaskGraphLayout(.timeline)
        XCTAssertEqual(MonitorConnection.subscribe(for: m).graphLayout, "timeline")
        // Home's mini graph shares the subscription and always takes auto.
        m.go(.home)
        let s = MonitorConnection.subscribe(for: m)
        XCTAssertTrue(s.views.contains(.taskGraph))
        XCTAssertEqual(s.graphLayout, "")
    }
}
