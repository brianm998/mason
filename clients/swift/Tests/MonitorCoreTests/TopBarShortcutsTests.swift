// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import MonitorCore

final class TopBarShortcutsTests: XCTestCase {
    func testHostsPageRoundTrips() {
        XCTAssertEqual(Page.hosts.url.absoluteString, "mason://hosts")
        XCTAssertEqual(Page.from(url: URL(string: "mason://hosts")!), .hosts)
        var h = NavHistory()
        h.go(.hosts)
        XCTAssertEqual(h.current, .hosts)
    }

    func testNeedsYouLook() {
        XCTAssertEqual(TopBarShortcut.needsYouLook(attention: 0), .init(useAttentionColour: false, badge: nil))
        XCTAssertEqual(TopBarShortcut.needsYouLook(attention: 3), .init(useAttentionColour: true, badge: "3"))
    }

    func testShortcutsInOrderWithPagesAndHelp() {
        XCTAssertEqual(TopBarShortcut.all.map(\.identifier),
                       ["nav:needs-you", "nav:graph", "nav:timeline", "nav:projects", "nav:hosts"])
        XCTAssertEqual(TopBarShortcut.all.map(\.page), [.section("needs_attention"), .graph, .timeline, .projects, .hosts])
        XCTAssertEqual(TopBarShortcut.all.map(\.symbol), ["exclamationmark.bubble", "point.3.connected.trianglepath.dotted",
                                                          "chart.bar.xaxis", "square.grid.2x2", "server.rack"])
        XCTAssertEqual(TopBarShortcut.all[0].help, "Tasks that need you")
        XCTAssertTrue(TopBarShortcut.all[4].isSelected(current: .hosts))
        XCTAssertFalse(TopBarShortcut.all[4].isSelected(current: .home))
    }
}
