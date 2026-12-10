// SPDX-License-Identifier: GPL-3.0-or-later

import CoreGraphics
import MasonProtocol
import XCTest

@testable import MonitorCore

/// Task #2213: fixed gaps, fixed padding and the card text layout at every card size.
final class TaskGraphCardFitTests: XCTestCase {
    private func node(_ id: UInt64, slot: UInt32, lane: UInt32) -> Mason_V1_GraphNode {
        var n = Mason_V1_GraphNode()
        n.id = id; n.key = "#\(id)"; n.slot = slot; n.lane = lane; n.status = "running"
        return n
    }

    private func fixture() -> TaskGraphView {
        var v = TaskGraphView()
        v.nodes = [node(1, slot: 0, lane: 0), node(2, slot: 1, lane: 0), node(3, slot: 1, lane: 1)]
        return v
    }

    func testGapsBetweenNeighbouringCardsAreFixedAtEveryStep() {
        for scale in TaskGraphGeometry.scaleSteps {
            let h = TaskGraphGeometry(fixture(), scale: scale)
            XCTAssertEqual(h.cardRect(slot: 1, lane: 0).minX - h.cardRect(slot: 0, lane: 0).maxX, 12, accuracy: 0.001, "slot gap, horizontal, \(scale)")
            XCTAssertEqual(h.cardRect(slot: 0, lane: 1).minY - h.cardRect(slot: 0, lane: 0).maxY, 20, accuracy: 0.001, "lane gap, horizontal, \(scale)")
            let v = TaskGraphGeometry(fixture(), scale: scale, vertical: true)
            XCTAssertEqual(v.cardRect(slot: 0, lane: 1).minX - v.cardRect(slot: 0, lane: 0).maxX, 20, accuracy: 0.001, "lane gap, vertical, \(scale)")
            // A vertical row is at least as tall as the stacked heading (#2174); the gap is 12 when the card is the taller.
            let gap = v.cardRect(slot: 1, lane: 0).minY - v.cardRect(slot: 0, lane: 0).maxY
            XCTAssertEqual(gap, v.slotStep - v.cardH, accuracy: 0.001)
            if v.cardH >= v.headingBlockHeight { XCTAssertEqual(gap, 12, accuracy: 0.001, "slot gap, vertical, \(scale)") }
        }
    }

    func testAnArcStaysInsideTheLaneGapAtEveryStep() {
        for scale in TaskGraphGeometry.scaleSteps {
            for vertical in [false, true] {
                let g = TaskGraphGeometry(fixture(), scale: scale, vertical: vertical)
                let a = g.cardRect(slot: 0, lane: 0), b = g.cardRect(slot: 1, lane: 0)
                let e = g.edge(from: a, to: b, arc: true)
                let c = try! XCTUnwrap(e.control)
                // A quadratic curve's middle is halfway between the chord's middle and the control point.
                if vertical {
                    let top = (e.start.x + e.end.x) / 2 * 0.5 + c.x * 0.5
                    XCTAssertEqual(a.minX - top, TaskGraphGeometry.arcRise, accuracy: 0.001)
                } else {
                    let top = (e.start.y + e.end.y) / 2 * 0.5 + c.y * 0.5
                    XCTAssertEqual(a.minY - top, TaskGraphGeometry.arcRise, accuracy: 0.001)
                }
                XCTAssertLessThanOrEqual(TaskGraphGeometry.arcRise, 14)
                XCTAssertLessThan(TaskGraphGeometry.arcRise, TaskGraphGeometry.laneGap)
                XCTAssertEqual(g.edge(from: a, to: b, arc: false).end.x.isFinite, true)
            }
        }
    }

    func testArrowheadsDoNotScale() {
        let one = TaskGraphGeometry(fixture(), scale: 1), three = TaskGraphGeometry(fixture(), scale: 3)
        let e1 = one.edge(from: one.cardRect(slot: 1, lane: 0), to: one.cardRect(slot: 0, lane: 0), arc: false)
        let e3 = three.edge(from: three.cardRect(slot: 1, lane: 0), to: three.cardRect(slot: 0, lane: 0), arc: false)
        XCTAssertEqual(hypot(e1.wingA.x - e1.wingB.x, e1.wingA.y - e1.wingB.y), hypot(e3.wingA.x - e3.wingB.x, e3.wingA.y - e3.wingB.y), accuracy: 0.001)
        XCTAssertEqual(abs(e1.end.x - e1.wingA.x), abs(e3.end.x - e3.wingA.x), accuracy: 0.001)
    }

    func testPaddingIsFixedAtEveryStep() {
        for scale in TaskGraphGeometry.scaleSteps {
            for hasCount in [false, true] {
                let block = TaskGraphGeometry.barBlockHeight(scale: scale, hasCount: hasCount)
                let bar = GraphProgressBar.height * CGFloat(scale)
                XCTAssertEqual(block, (hasCount ? TaskGraphGeometry.countLineHeight + 1 : 0) + bar + 5, accuracy: 0.001)
            }
        }
        XCTAssertEqual(TaskGraphGeometry.cardTopPad, 4)
        XCTAssertEqual(TaskGraphGeometry.cardBottomPad, 5)
    }

    func testTheTitleDropsBeforeTheTextTouchesTheBar() {
        for scale in TaskGraphGeometry.scaleSteps {
            let hasCount = scale >= GraphProgressBar.countFromScale
            let l = TaskGraphGeometry.cardLayout(scale: scale, titleLines: 9, hasStatus: true, hasCount: hasCount)
            let room = TaskGraphGeometry.textColumnHeight(scale: scale, hasCount: hasCount)
            XCTAssertLessThanOrEqual(l.textHeight, max(room, TaskGraphGeometry.keyLineHeight), "scale \(scale)")
            XCTAssertGreaterThanOrEqual(l.titleLines, 0)
        }
        let small = TaskGraphGeometry.cardLayout(scale: 0.75, titleLines: 1, hasStatus: false, hasCount: false)
        XCTAssertEqual(small.titleLines, 0, "no room for a title at 0.75")
        XCTAssertEqual(TaskGraphGeometry.cardLayout(scale: 1, titleLines: 1, hasStatus: false, hasCount: false).titleLines, 1)
    }

    func testTheKeyLineHoldsTheProjectAtEveryStep() {
        for scale in TaskGraphGeometry.scaleSteps {
            let l = TaskGraphGeometry.cardLayout(scale: scale, titleLines: 9, hasStatus: true, hasCount: true)
            let frames = TaskGraphGeometry.textFrames(scale: scale, layout: l, hasCount: true)
            // One frame for the key line (key and project), then only title and status lines: no project line.
            XCTAssertEqual(frames.count, 1 + l.titleLines + (l.showStatus ? 1 : 0) + 1, "scale \(scale)")
            XCTAssertEqual(frames[0].minY, TaskGraphGeometry.cardTopPad)
            XCTAssertEqual(frames[0].height, TaskGraphGeometry.keyLineHeight)
        }
    }
}
