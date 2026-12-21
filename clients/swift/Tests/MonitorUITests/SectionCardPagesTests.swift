// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// Task #2219: the stage pages and the Landed page drawn as cards, offscreen (ImageRenderer).
@MainActor
final class SectionCardPagesTests: XCTestCase {
    private func row(_ id: UInt64, state: String, actions: [String] = []) -> TaskRow {
        var r = TaskRow()
        r.id = id; r.key = "#\(id)"; r.project = "mason"; r.title = "Task number \(id) with a title"
        r.state = state; r.allowedActions = actions
        return r
    }

    private func model(state: String, actions: [String] = []) -> MonitorModel {
        let m = MonitorModel()
        m.connected = true; m.isOwner = true
        var s = SidebarSection(); s.state = state
        s.rows = (1...6).map { row(UInt64($0), state: state, actions: actions) }
        var sb = SidebarView(); sb.sections = [s]
        var v = Mason_V1_View(); v.body = .sidebar(sb)
        var u = Mason_V1_ViewUpdate(); u.view = v
        var msg = Mason_V1_ServerMessage(); msg.view = u
        m.apply(msg)
        return m
    }

    private func render<V: View>(_ v: V, width: CGFloat = 700) -> NSBitmapImageRep? {
        let r = ImageRenderer(content: v.environment(\.theme, Theme(dark: false, scale: 1)).frame(width: width))
        r.scale = 1
        return r.cgImage.map { NSBitmapImageRep(cgImage: $0) }
    }

    private func setSize(_ m: MonitorModel, _ view: String, _ size: TaskCardSize) {
        while m.taskCardSize(view: view, fallback: .m) != size {
            m.stepTaskCardSize(view: view, up: size > m.taskCardSize(view: view, fallback: .m), fallback: .m)
        }
    }

    func testQueuedRendersAtTheSmallestAndLargestSize() throws {
        let m = model(state: "queued")
        let view = TaskCardGrid.sectionView("queued")
        var heights: [Int] = []
        for size in [TaskCardSize.xs, .xxl] {
            setSize(m, view, size)
            let rep = try XCTUnwrap(render(StageRows(model: m, name: "queued")))
            heights.append(rep.pixelsHigh)
        }
        XCTAssertLessThan(heights[0], heights[1])
    }

    func testTestingKeepsItsPerCardSkipControl() throws {
        let m = model(state: "testing", actions: ["skip_test"])
        XCTAssertNotNil(render(StageRows(model: m, name: "testing")))
        let page = StageRows(model: m, name: "testing")
        let first = m.sectionRows("testing")[0]
        XCTAssertNotNil(page.accessory(first))
        XCTAssertNil(StageRows(model: m, name: "queued").accessory(first))
        m.isOwner = false
        XCTAssertNil(page.accessory(first))
    }

    func testPhoneColumnRenders() throws {
        XCTAssertNotNil(render(StageRows(model: model(state: "queued"), name: "queued", compact: true), width: 320))
    }

    func testLandedCardsUseTheSharedCard() throws {
        var c = Mason_V1_LandedCard(); c.id = 3; c.key = "T-3"; c.title = "Done thing"; c.landedMs = 1_000_000
        let t = LandedRules.content(c, nowMs: 2_000_000)
        XCTAssertEqual(t.status, "done")
        XCTAssertEqual(t.key, "T-3")
        XCTAssertFalse(t.activity.isEmpty)
    }

    func testLandedCardWidthNeverExceedsTheInnerWidth() {
        for size in TaskCardSize.allCases {
            for zoom in [1.0, 1.5] {
                for w in [200.0, 325.0, 600.0] {
                    XCTAssertEqual(LandedRules.cardWidth(inner: w, size: size, zoom: zoom), CGFloat(w))
                }
                let box = size.box(zoom: zoom).width
                XCTAssertEqual(LandedRules.cardWidth(inner: nil, size: size, zoom: zoom), box)
                XCTAssertEqual(LandedRules.cardWidth(inner: .infinity, size: size, zoom: zoom), box)
                XCTAssertEqual(LandedRules.cardWidth(inner: .nan, size: size, zoom: zoom), box)
                XCTAssertEqual(LandedRules.cardWidth(inner: -5, size: size, zoom: zoom), 0)
            }
        }
    }
}
