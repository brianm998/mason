// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import MonitorCore
import XCTest

@testable import MonitorUI

/// Task #2175: a zone heading's double click goes where the tile's double click goes.
@MainActor
final class ZoneHeadingDoubleClickTests: XCTestCase {
    private static let states = ["exploring", "developing", "testing", "review", "landing", "proposed", "failed", "landed"]

    private func model(rows n: Int, connected: Bool = true) -> MonitorModel {
        let m = MonitorModel()
        m.connected = connected
        var sb = SidebarView()
        sb.sections = Self.states.map { st in
            var s = SidebarSection()
            s.state = st; s.title = st.capitalized; s.count = UInt32(n)
            s.rows = (0..<n).map { i in
                var r = TaskRow(); r.id = UInt64(100 + i); r.key = "#\(100 + i)"; r.title = "t"; r.project = "web"; r.state = st
                return r
            }
            return s
        }
        m.sidebar = sb
        return m
    }

    func testHeadingDoubleClickLeadsWhereTheTileDoubleClickLeads() {
        for n in [0, 1, 3] {
            for connected in [true, false] {
                for st in Self.states {
                    let tile = model(rows: n, connected: connected)
                    tile.tileDoubleClicked(state: st)
                    let heading = model(rows: n, connected: connected)
                    zoneHeadingTapped(model: heading, state: st, clicks: 2)
                    XCTAssertEqual(heading.page, tile.page, "\(st) n=\(n) connected=\(connected)")
                }
            }
        }
    }

    func testHeadingDoubleClickCases() {
        let three = model(rows: 3)
        zoneHeadingTapped(model: three, state: "developing", clicks: 2)
        XCTAssertEqual(three.page, .section("developing"))
        let one = model(rows: 1)
        zoneHeadingTapped(model: one, state: "developing", clicks: 2)
        XCTAssertEqual(one.page, .task(100))
        let none = model(rows: 0)
        zoneHeadingTapped(model: none, state: "failed", clicks: 2)
        XCTAssertEqual(none.page, .home)
        let off = model(rows: 3, connected: false)
        zoneHeadingTapped(model: off, state: "developing", clicks: 2)
        XCTAssertEqual(off.page, .home)
    }

    func testSingleClickOnAHeadingChangesNothing() {
        let m = model(rows: 3)
        let scroll = m.scrollTarget
        zoneHeadingTapped(model: m, state: "developing", clicks: 1)
        XCTAssertEqual(m.page, .home)
        XCTAssertEqual(m.scrollTarget, scroll)
    }
}
