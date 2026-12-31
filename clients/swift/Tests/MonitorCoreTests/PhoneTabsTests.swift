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

    /// Task #4844: a project card's title goes Home, and the phone's Home tab is selected.
    @MainActor
    func testAProjectCardsTitleSelectsHome() {
        let m = MonitorModel()
        m.phoneTabs.show(.projects)
        m.go(.projects)
        m.showProject("web")
        XCTAssertEqual(m.phoneTabs.selected, .home)
        XCTAssertEqual(m.phoneTabs.stack(.more), [.projects])
    }

    /// A swipe back from the page leaves the model on Home without asking for it.
    @MainActor
    func testAPageChangeThatDidNotAskForHomeLeavesTheTabAlone() {
        let m = MonitorModel()
        m.phoneTabs.show(.projects)
        m.go(.projects)
        m.phoneTabs.replace([], in: .more)
        m.go(.home)
        m.phoneTabs.follow(m.page)
        XCTAssertEqual(m.phoneTabs.selected, .more)
        m.openProjectState("web", state: "failed")
        m.phoneTabs.follow(m.page)
        XCTAssertEqual(m.phoneTabs.selected, .tasks)
    }
}
