// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import MonitorCore

/// #2313: the phone's tab bar rules.
final class PhoneTabsTests: XCTestCase {
    private let pages: [Page] = [
        .home, .task(1), .landing, .landed, .releases, .release(2), .downloads, .usage, .pipeline, .health,
        .settings, .graph, .timeline, .landingBatch(3), .landingHistory("p"), .landingQueue("p"), .landingDebts("p"), .section("failed"),
    ]

    func testEveryPageHasOneTab() {
        let expected: [Page: PhoneTab] = [
            .home: .home, .task(1): .tasks, .graph: .tasks, .timeline: .tasks, .section("failed"): .tasks,
            .landing: .landing, .landed: .landing, .landingBatch(3): .landing,
            .landingHistory("p"): .landing, .landingQueue("p"): .landing, .landingDebts("p"): .landing,
            .usage: .more, .releases: .more, .release(2): .more, .downloads: .more,
            .health: .more, .settings: .more, .pipeline: .more,
        ]
        for p in pages { XCTAssertEqual(PhoneTab.owning(p), expected[p], "\(p)") }
        XCTAssertLessThanOrEqual(PhoneTab.allCases.count, 5)
    }

    func testAttentionBadge() {
        XCTAssertNil(PhoneTab.attentionBadge(0))
        XCTAssertEqual(PhoneTab.attentionBadge(3), 3)
    }

    func testShowSelectsTheOwningTabAndPushes() {
        var n = PhoneTabNav()
        n.show(.usage)
        XCTAssertEqual(n.selected, .more)
        XCTAssertEqual(n.stack(.more), [.usage])
        n.show(.task(7))
        XCTAssertEqual(n.selected, .tasks)
        XCTAssertEqual(n.stack(.tasks), [.task(7)])
        XCTAssertEqual(n.stack(.more), [.usage])
    }

    func testFollowPushesOnTheOwningTab() {
        var n = PhoneTabNav()
        n.follow(.landingBatch(4))
        XCTAssertEqual(n.selected, .landing)
        XCTAssertEqual(n.stack(.landing), [.landingBatch(4)])
        n.follow(.landingBatch(4))
        XCTAssertEqual(n.stack(.landing), [.landingBatch(4)])
    }

    func testFollowHomeOnAnEmptyStackPushesNothing() {
        var n = PhoneTabNav()
        n.follow(.home)
        XCTAssertEqual(n, PhoneTabNav())
        XCTAssertTrue(n.stack(.home).isEmpty)
    }

    func testReplacePopsOneTab() {
        var n = PhoneTabNav()
        n.show(.task(1))
        n.replace([], in: .tasks)
        XCTAssertTrue(n.stack(.tasks).isEmpty)
    }

    func testSearchMatchesTitleKeyIdAndProjectNotBody() {
        var r = TaskRow()
        r.id = 1234
        r.key = "#1234"
        r.title = "Make the Phone fit"
        r.project = "mason"
        r.body = "secretword"
        XCTAssertTrue(PhoneSearch.matches(r, query: ""))
        XCTAssertTrue(PhoneSearch.matches(r, query: "  "))
        XCTAssertTrue(PhoneSearch.matches(r, query: "phone"))
        XCTAssertTrue(PhoneSearch.matches(r, query: "#1234"))
        XCTAssertTrue(PhoneSearch.matches(r, query: "1234"))
        XCTAssertTrue(PhoneSearch.matches(r, query: "MASON"))
        XCTAssertFalse(PhoneSearch.matches(r, query: "secretword"))
        XCTAssertFalse(PhoneSearch.matches(r, query: "nothing"))
    }
}
