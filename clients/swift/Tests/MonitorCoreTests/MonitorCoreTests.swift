// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import Combine
import XCTest

@testable import MonitorCore

@MainActor
final class MonitorCoreTests: XCTestCase {
    // MARK: fixtures

    func row(_ id: UInt64, state: String, title: String = "t", project: String = "web", body: String = "", actions: [String] = []) -> TaskRow {
        var r = TaskRow()
        r.id = id
        r.key = "#\(id)"
        r.title = title
        r.project = project
        r.state = state
        r.body = body
        r.allowedActions = actions
        return r
    }

    func section(_ state: String, collapsed: Bool = false, rows: [TaskRow] = []) -> SidebarSection {
        var s = SidebarSection()
        s.state = state
        s.title = state.capitalized
        s.count = UInt32(rows.count)
        s.collapsed = collapsed
        s.rows = rows
        return s
    }

    func model(connected: Bool = true) -> MonitorModel {
        let m = MonitorModel()
        var h = HeaderView()
        h.status = "1 needs you"
        h.attention = 1
        var c = StateCount()
        c.state = "queued"
        c.count = 4
        h.counts = [c]
        m.header = h
        var sb = SidebarView()
        sb.sections = [
            section("queued", rows: [row(1, state: "queued", title: "Rate limits", body: "add headers"), row(2, state: "queued", title: "Paging", project: "ios")]),
            section("failed", collapsed: true, rows: [row(3, state: "failed", actions: ["retry", "cancel"])]),
        ]
        m.sidebar = sb
        m.connected = connected
        return m
    }

    // MARK: mascot choice

    func testHomeMascotFollowsTheDaemonsState() {
        let m = model(connected: false)
        XCTAssertEqual(m.homeMascot.id, "not_connected")
        m.connected = true
        XCTAssertEqual(m.homeMascot.id, "needs_attention")
        var h = m.header!; h.attention = 0; m.header = h
        m.home = HomeView()
        XCTAssertEqual(m.homeMascot, MascotChoice(id: "no_tasks", large: true))
        var hv = HomeView()
        hv.stages = [section("queued", rows: [row(1, state: "queued")])]
        m.home = hv
        XCTAssertEqual(m.homeMascot, MascotChoice(id: "all_clear", large: false))
        var a = Mason_V1_ActiveModel(); a.task = 1
        hv.active = [a]
        m.home = hv
        XCTAssertEqual(m.homeMascot.id, "developing")
    }

    func testSearchWithNoMatchesSaysSo() {
        let m = model()
        XCTAssertFalse(m.searchMatchesNothing)
        m.search.text = "rate"
        XCTAssertFalse(m.searchMatchesNothing)
        m.search.text = "zzzz"
        XCTAssertTrue(m.searchMatchesNothing)
        XCTAssertEqual(searchNoMatchText, "Nothing matched.")
    }

    // MARK: the attention sound

    private func sidebarUpdate(_ sections: [SidebarSection]) -> Mason_V1_View {
        var sb = SidebarView()
        sb.sections = sections
        var v = Mason_V1_View()
        v.body = .sidebar(sb)
        return v
    }

    func testSomethingNewNeedingYouChimesOnceAndTheFirstUpdateIsSilent() {
        let m = MonitorModel()
        var chimes = 0
        m.onAttention = { chimes += 1 }
        let waiting = section("needs_attention", rows: [row(1, state: "developing")])
        m.apply(sidebarUpdate([waiting]))
        XCTAssertEqual(chimes, 0, "what was already waiting when the monitor opened is silent")
        m.apply(sidebarUpdate([waiting]))
        XCTAssertEqual(chimes, 0, "the same task again is not new")
        m.apply(sidebarUpdate([section("needs_attention", rows: [row(1, state: "developing"), row(2, state: "testing")])]))
        XCTAssertEqual(chimes, 1, "a second task needs you")
        m.apply(sidebarUpdate([section("failed", rows: [row(3, state: "failed")])]))
        XCTAssertEqual(chimes, 2, "a failure needs you")
        m.apply(sidebarUpdate([section("queued", rows: [row(4, state: "queued")])]))
        XCTAssertEqual(chimes, 2, "a queued task does not")
    }

    func testMutedIsSilentAndChangingProjectDoesNotChime() {
        let m = MonitorModel()
        var chimes = 0
        m.onAttention = { chimes += 1 }
        m.apply(sidebarUpdate([section("needs_attention", rows: [])]))
        m.muted = true
        m.apply(sidebarUpdate([section("needs_attention", rows: [row(1, state: "developing")])]))
        XCTAssertEqual(chimes, 0, "muted")
        m.muted = false
        m.apply(sidebarUpdate([section("needs_attention", rows: [row(1, state: "developing")])]))
        XCTAssertEqual(chimes, 0, "it was seen while muted, so it is not new when unmuted")
        m.project = "ios"
        m.apply(sidebarUpdate([section("needs_attention", rows: [row(9, state: "developing")])]))
        XCTAssertEqual(chimes, 0, "a different project's list is a fresh start")
    }

    // MARK: navigation

    func testHistoryIsBrowserStyle() {
        var h = NavHistory()
        XCTAssertFalse(h.canGoBack || h.canGoForward)
        h.go(.task(1)); h.go(.landing)
        XCTAssertEqual(h.current, .landing)
        h.goBack()
        XCTAssertEqual(h.current, .task(1))
        XCTAssertTrue(h.canGoForward)
        h.goForward()
        XCTAssertEqual(h.current, .landing)
        // Selecting something new clears what was gone forward to.
        h.goBack(); h.go(.usage)
        XCTAssertFalse(h.canGoForward)
        // Home clears the selection and is itself a step.
        h.goHome()
        XCTAssertEqual(h.current, .home)
        h.goBack()
        XCTAssertEqual(h.current, .usage)
        // Going to where you already are changes nothing.
        let before = h
        h.go(.usage)
        XCTAssertEqual(h, before)
    }

    func testBackAndForwardRestoreEachEntrysScroll() {
        var h = NavHistory()
        h.go(.task(5), scroll: 300)           // left Home at 300
        XCTAssertEqual(h.restore, 0, "a new selection starts at the top")
        h.goBack(scroll: 40)                  // left task 5 at 40
        XCTAssertEqual(h.current, .home)
        XCTAssertEqual(h.restore, 300)
        h.goForward(scroll: 300)
        XCTAssertEqual(h.current, .task(5))
        XCTAssertEqual(h.restore, 40)
    }

    func testTheSamePageTwiceKeepsTwoPositions() {
        var h = NavHistory()
        h.go(.task(5), scroll: 100); h.go(.home, scroll: 10); h.go(.task(9), scroll: 700)
        h.goBack(scroll: 1)
        XCTAssertEqual(h.restore, 700)
        h.goBack(scroll: 2)
        XCTAssertEqual(h.current, .task(5))
        XCTAssertEqual(h.restore, 10)
        h.goBack(scroll: 3)
        XCTAssertEqual(h.current, .home)
        XCTAssertEqual(h.restore, 100)
    }

    func testGoHomeFromHomeKeepsItsPositionAndSelectingClearsForward() {
        var h = NavHistory()
        h.go(.landing, scroll: 5); h.goBack(scroll: 9)
        XCTAssertEqual(h.restore, 5)
        let before = h
        h.goHome(scroll: 77)
        XCTAssertEqual(h, before, "going where you already are changes nothing")
        h.go(.usage, scroll: 77)
        XCTAssertFalse(h.canGoForward)
        XCTAssertTrue(h.forwardScroll.isEmpty)
        h.goBack()
        XCTAssertEqual(h.restore, 77)
    }

    func testDeepLinksRoundTripAndRefuseOtherThings() {
        for p in [Page.home, .task(204), .landing, .usage, .pipeline, .health, .settings, .section("cpu"), .section("testing")] {
            XCTAssertEqual(Page.from(url: p.url), p, "\(p)")
        }
        XCTAssertNil(Page.from(url: URL(string: "https://example.com/task/1")!))
        XCTAssertNil(Page.from(url: URL(string: "mason://task/not-a-number")!))
        XCTAssertNil(Page.from(url: URL(string: "mason://task")!))
        XCTAssertNil(Page.from(url: URL(string: "mason://landing/extra")!))
        let m = model()
        m.open(url: URL(string: "mason://task/7")!)
        XCTAssertEqual(m.page, .task(7))
        m.open(url: URL(string: "mason://nonsense")!)
        XCTAssertEqual(m.page, .task(7), "an unknown link changes nothing")
    }

    // MARK: counts, banners and attention while disconnected

    func testTilesShowADashWhileDisconnectedNeverAStaleCountOrAFalseZero() {
        let m = model(connected: true)
        let c = m.header!.counts[0]
        XCTAssertEqual(m.tileCount(c), "4")
        XCTAssertEqual(m.attention, 1)
        m.disconnected()
        XCTAssertEqual(m.tileCount(c), "–")
        XCTAssertEqual(m.attention, 0, "no attention indicator on a stale count")
        let item = m.visibleItems().first { $0.id == "tile:queued" }!
        XCTAssertEqual(item.texts.first, "–")
    }

    func testIssuesTheTrackerDidNotImportAreATileAndAListWithTheirReasons() {
        let m = model()
        XCTAssertNil(m.visibleItems().first { $0.id == "tile:not_imported" }, "nothing to say, nothing shown")
        var p = Mason_V1_PendingIssue()
        p.project = "mason"
        p.number = 12
        p.title = "Add paging"
        p.reason = "10 self-tasks are open and the limit is 10"
        p.url = "https://github.com/o/r/issues/12"
        m.header!.pendingIssues = [p]
        let items = m.visibleItems()
        XCTAssertEqual(items.first { $0.id == "tile:not_imported" }?.texts, ["1", "not imported"])
        XCTAssertEqual(
            items.first { $0.id == "pending:mason:12" }?.texts,
            ["mason", "#12", "Add paging", "10 self-tasks are open and the limit is 10", "https://github.com/o/r/issues/12"]
        )
    }

    func testAProposedImportShowsItsIssueAndOffersApprove() {
        let m = model()
        var r = row(9, state: "proposed", title: "Add paging", actions: ["approve", "reject", "edit"])
        r.issue = 12
        r.issueURL = "https://github.com/o/r/issues/12"
        m.sidebar!.sections.append(section("proposed_imports", rows: [r]))
        let item = m.visibleItems().first { $0.id == "row:proposed_imports:9" }!
        XCTAssertTrue(item.texts.contains("issue #12"))
        XCTAssertTrue(item.texts.contains("https://github.com/o/r/issues/12"))
        XCTAssertEqual(item.actions, ["approve", "edit", "reject"])
    }

    func testTileLabelIsTheDaemonsLabelOrTheUnderscoreFallback() {
        let m = model(connected: true)
        var c = StateCount()
        c.state = "needs_attention"
        XCTAssertEqual(m.tileLabel(c), "needs attention", "an older daemon sends no label")
        c.label = "stuck"
        XCTAssertEqual(m.tileLabel(c), "stuck")
    }

    // MARK: sidebar

    func testHistorySectionsStartCollapsedAndChoicesAreRemembered() {
        let prefs = MemoryPreferences()
        let a = MonitorModel(preferences: prefs)
        a.sidebar = model().sidebar
        let failed = a.sidebar!.sections[1]
        let queued = a.sidebar!.sections[0]
        XCTAssertFalse(a.isExpanded(failed), "failed starts collapsed")
        XCTAssertTrue(a.isExpanded(queued))
        a.toggle(failed); a.toggle(queued)
        XCTAssertTrue(a.isExpanded(failed))
        XCTAssertFalse(a.isExpanded(queued))
        // A new session on the same device remembers.
        let b = MonitorModel(preferences: prefs)
        XCTAssertTrue(b.isExpanded(failed))
        XCTAssertFalse(b.isExpanded(queued))
    }

    func testClickingATileExpandsItsSectionAndScrollsToIt() {
        let m = model()
        m.sidebar = model().sidebar
        let failed = m.sidebar!.sections[1]
        XCTAssertFalse(m.isExpanded(failed))
        m.reveal(state: "failed")
        XCTAssertTrue(m.isExpanded(failed))
        XCTAssertEqual(m.scrollTarget, "failed")
    }

    func testDoubleClickOnAStateWithOneTaskExpandsScrollsAndOpensIt() {
        let m = model()
        m.tileClicked(state: "failed", clickCount: 1)
        XCTAssertEqual(m.page, .home, "a single click only reveals")
        m.tileClicked(state: "failed", clickCount: 2)
        XCTAssertTrue(m.isExpanded(m.sidebar!.sections[1]))
        XCTAssertEqual(m.scrollTarget, "failed")
        XCTAssertEqual(m.page, .task(3))
    }

    func testDoubleClickOnFailedWithSeveralOrNoTasks() {
        let m = model()
        var sb = m.sidebar!
        var f = sb.sections[1]
        var extra = f.rows[0]; extra.id = 30
        f.rows.append(extra); f.count = 2
        sb.sections[1] = f
        m.sidebar = sb
        m.tileClicked(state: "failed", clickCount: 2)
        XCTAssertEqual(m.scrollTarget, "failed")
        XCTAssertEqual(m.page, .section("failed"))
        XCTAssertEqual(MonitorModel.sectionTitle("failed"), "Failed")

        let z = model()
        var zs = z.sidebar!
        zs.sections[1].rows = []; zs.sections[1].count = 0
        z.sidebar = zs
        z.tileClicked(state: "failed", clickCount: 2)
        XCTAssertEqual(z.page, .home)

        let d = model()
        d.connected = false
        d.tileDoubleClicked(state: "failed")
        XCTAssertEqual(d.page, .home)
    }

    func testDoubleClickWithSeveralTasksExpandsAndScrollsAndOpensTheStagePage() {
        let m = model()
        m.tileClicked(state: "queued", clickCount: 1)
        XCTAssertEqual(m.page, .home, "a single click only reveals")
        m.tileClicked(state: "queued", clickCount: 2)
        XCTAssertTrue(m.isExpanded(m.sidebar!.sections[0]))
        XCTAssertEqual(m.scrollTarget, "queued")
        XCTAssertEqual(m.page, .section("queued"))
    }

    func testDoubleClickOnAStageWithThreeTasksOpensItsPageAndOneTaskOpensTheTask() {
        let m = model()
        m.sidebar!.sections.append(section("testing", rows: [row(10, state: "testing"), row(11, state: "testing"), row(12, state: "testing")]))
        m.sidebar!.sections.append(section("review", rows: [row(20, state: "review")]))
        m.tileClicked(state: "testing", clickCount: 2)
        XCTAssertEqual(m.page, .section("testing"))
        m.tileClicked(state: "review", clickCount: 2)
        XCTAssertEqual(m.page, .task(20))
        m.sidebar!.sections.append(section("landing", rows: [row(30, state: "landing"), row(31, state: "landing")]))
        m.tileClicked(state: "landing", clickCount: 2)
        XCTAssertEqual(m.page, .landing)
    }

    func testLandedPageUrlSectionAndTileDoubleClick() {
        XCTAssertEqual(Page.landed.url.absoluteString, "mason://landed")
        XCTAssertEqual(Page.from(url: Page.landed.url), .landed)
        XCTAssertEqual(Page.sectionPage("landed"), .landed)
        for n in 0...2 {
            let m = model()
            m.sidebar!.sections.append(section("landed", rows: (0..<n).map { row(UInt64(60 + $0), state: "landed") }))
            m.tileClicked(state: "landed", clickCount: 2)
            XCTAssertEqual(m.page, .landed, "\(n) rows")
        }
        let off = model(connected: false)
        off.sidebar!.sections.append(section("landed", rows: [row(60, state: "landed")]))
        off.tileClicked(state: "landed", clickCount: 2)
        XCTAssertEqual(off.page, .home)
    }

    func testDoubleClickOnStuckOrProposedWithSeveralTasksOpensTheirPage() {
        for state in ["needs_attention", "proposed"] {
            let m = model()
            m.sidebar!.sections.append(section(state, collapsed: true, rows: [row(40, state: state), row(41, state: state)]))
            m.tileClicked(state: state, clickCount: 2)
            let sec = m.sidebar!.sections.first { $0.state == state }!
            XCTAssertTrue(m.isExpanded(sec), state)
            XCTAssertEqual(m.scrollTarget, state)
            XCTAssertEqual(m.page, .section(state))
            XCTAssertEqual(m.sectionRows(state).map(\.id), [40, 41])
            let one = model()
            one.sidebar!.sections.append(section(state, rows: [row(42, state: state)]))
            one.tileClicked(state: state, clickCount: 2)
            XCTAssertEqual(one.page, .task(42))
            let off = model(connected: false)
            off.sidebar!.sections.append(section(state, rows: [row(40, state: state), row(41, state: state)]))
            off.tileClicked(state: state, clickCount: 2)
            XCTAssertEqual(off.page, .home, "disconnected does nothing")
        }
        XCTAssertEqual(MonitorModel.sectionTitle("needs_attention"), "Needs you")
        XCTAssertEqual(MonitorModel.sectionTitle("proposed"), "Proposed")
    }

    func testSectionUrlsRoundTripToTheirPages() {
        for name in Page.sectionNames {
            let page = Page.sectionPage(name)
            XCTAssertNotNil(page, name)
            XCTAssertEqual(Page.from(url: URL(string: "mason://section/\(name)")!), page, name)
            XCTAssertEqual(Page.from(url: page!.url), page, name)
        }
        XCTAssertEqual(Page.sectionPage("landing"), .landing)
        XCTAssertEqual(Page.section("testing").url.absoluteString, "mason://section/testing")
        XCTAssertNil(Page.from(url: URL(string: "mason://section/nonsense")!))
        XCTAssertNil(Page.from(url: URL(string: "mason://section")!))
        var h = NavHistory()
        h.go(.section("cpu"))
        h.goBack()
        XCTAssertEqual(h.current, .home)
        h.goForward()
        XCTAssertEqual(h.current, .section("cpu"))
    }

    func testTestingPageRowsKeepTheSidebarOrderAndSkipSendsTheSidebarCommand() {
        let m = model()
        m.isOwner = true
        var a = row(10, state: "testing", actions: ["skip_test"]); a.step = "test"
        var b = row(11, state: "testing", actions: ["cancel"])
        var c = row(12, state: "testing", actions: ["skip_test"]); c.step = "test"
        var cell = Mason_V1_ProgressCell()
        cell.state = .part; cell.run = 1; cell.done = 3; cell.total = 8; cell.unit = "suites"
        cell.totalSource = .sourceReported
        a.progress = [cell]
        b.step = "test"
        m.sidebar!.sections.append(section("testing", rows: [b, a, c]))
        XCTAssertEqual(m.sectionRows("testing").map(\.id), [11, 10, 12], "the sidebar's order, not re-sorted")
        XCTAssertEqual(m.skippableRows(m.sectionRows("testing")).map(\.id), [10, 12])
        var sent: [Mason_V1_Command] = []
        m.sender = { sent.append($0) }
        m.skipAllTests(m.sectionRows("testing"))
        XCTAssertEqual(sent.map { $0.skip.task }, [10, 12])
        XCTAssertEqual(sent.map { $0.skip.step }, ["test", "test"])
        // masond answers the first two (task #522: a second click while one is pending sends nothing).
        for c in sent { var r = Mason_V1_CommandResult(); r.id = c.id; r.ok = false; r.error = "no"; var sm = Mason_V1_ServerMessage(); sm.result = r; m.apply(sm) }
        m.skipTest(10, step: "test")
        XCTAssertEqual(sent.last?.skip.task, 10, "one row's button sends the same command")
        XCTAssertEqual(MonitorModel.suiteProgress(a), "3 of 8 suites")
        XCTAssertEqual(MonitorModel.suiteProgress(b), "")
    }

    func testSkipAllOverRowsWithNoStepSendsOnePerTaskAndSaysSo() {
        let m = model()
        m.isOwner = true
        let rows = [row(20, state: "testing", actions: ["skip_test"]), row(21, state: "testing", actions: ["skip_test"])]
        m.sidebar!.sections.append(section("testing", rows: rows))
        var sent: [Mason_V1_Command] = []
        m.sender = { sent.append($0) }
        m.skipAllTests(m.sectionRows("testing"))
        XCTAssertEqual(sent.map { $0.skip.task }, [20, 21])
        XCTAssertEqual(sent.map { $0.skip.step }, ["", ""], "the daemon reads an empty step as the test step")
        XCTAssertNil(m.skipNotice, "nothing is said before masond has answered")
        for c in sent {
            var r = Mason_V1_CommandResult(); r.id = c.id; r.ok = true
            var msg = Mason_V1_ServerMessage(); msg.result = r
            m.apply(msg)
        }
        XCTAssertEqual(m.skipNotice, "Skipped testing for 2 tasks")
    }

    func testSkipAllSaysWhyWhenItCannotAct() {
        let m = model()
        m.sidebar!.sections.append(section("testing", rows: [row(20, state: "testing", actions: ["skip_test"])]))
        var sent: [Mason_V1_Command] = []
        m.sender = { sent.append($0) }
        m.isOwner = false
        XCTAssertNotNil(m.skipDisabledReason)
        m.skipAllTests(m.sectionRows("testing"))
        XCTAssertTrue(sent.isEmpty)
        XCTAssertEqual(m.skipNotice, m.skipDisabledReason)
        m.isOwner = true
        m.sidebar!.sections[m.sidebar!.sections.count - 1].rows = [row(21, state: "testing", actions: ["cancel"])]
        m.skipAllTests(m.sectionRows("testing"))
        XCTAssertEqual(m.skipNotice, "Nothing to skip: no task here allows it")
    }

    func testARefusedCommandResultIsAMessage() {
        let m = model()
        var f = Mason_V1_ServerMessage()
        f.result = .with { $0.id = "m1"; $0.ok = false; $0.error = "there is no step `x`" }
        m.apply(f)
        XCTAssertEqual(m.lastResult, "there is no step `x`")
    }

    /// The daemon lists tracker-imported proposals in their own section (`proposed_imports`) but
    /// counts them in the proposed tile: one plain proposal beside thirty imports is not "one".
    func testProposedTileCoversTheTrackerImportsSection() {
        let m = model()
        let imports = (100..<103).map { row(UInt64($0), state: "proposed") }
        m.sidebar!.sections.append(section("proposed", rows: [row(40, state: "proposed")]))
        m.sidebar!.sections.append(section("proposed_imports", collapsed: true, rows: imports))
        XCTAssertEqual(m.sectionRows("proposed").map(\.id), [40, 100, 101, 102])
        m.tileClicked(state: "proposed", clickCount: 2)
        XCTAssertEqual(m.page, .section("proposed"), "four proposals open the page, not the plain one")
        XCTAssertTrue(m.isExpanded(m.sidebar!.sections.first { $0.state == "proposed_imports" }!))
        var c = StateCount(); c.state = "proposed"; c.count = 4
        m.go(.task(101))
        XCTAssertTrue(m.tileShowsCurrentTask(c), "an imported proposal is one of the tile's tasks")

        let onlyImports = model()
        onlyImports.sidebar!.sections.append(section("proposed", rows: []))
        onlyImports.sidebar!.sections.append(section("proposed_imports", collapsed: true, rows: [row(100, state: "proposed")]))
        onlyImports.tileClicked(state: "proposed", clickCount: 1)
        XCTAssertEqual(onlyImports.scrollTarget, "proposed_imports", "scrolls to the section that has the tasks")
        onlyImports.tileClicked(state: "proposed", clickCount: 2)
        XCTAssertEqual(onlyImports.page, .task(100), "a lone imported proposal opens")
    }

    func testDoubleClickOnAnEmptyStateChangesNothingBeyondTheReveal() {
        let m = model()
        m.sidebar!.sections.append(section("canceled", collapsed: true))
        m.tileClicked(state: "canceled", clickCount: 2)
        XCTAssertEqual(m.page, .home)
    }

    func testDoubleClickStillOpensTheLoneTaskWhenSearchHidesIt() {
        let m = model()
        m.search.text = "zzz-no-match"
        m.tileClicked(state: "failed", clickCount: 2)
        XCTAssertEqual(m.page, .task(3))
        XCTAssertEqual(m.search.text, "zzz-no-match")
    }

    func testDoubleClickWhileDisconnectedDoesNothing() {
        let m = model(connected: false)
        m.revealAndOpenIfOne(state: "failed")
        XCTAssertEqual(m.page, .home)
        XCTAssertNil(m.scrollTarget)
        XCTAssertFalse(m.isExpanded(m.sidebar!.sections[1]))
    }

    func testTooltipMentionsDoubleClickOnlyForACountOfOne() {
        let m = model()
        var c = StateCount(); c.state = "failed"; c.tooltip = "tip"
        c.count = 1
        XCTAssertEqual(m.tileTooltip(c), "tip\nDouble-click to open it")
        c.count = 2
        XCTAssertEqual(m.tileTooltip(c), "tip")
        c.count = 1; m.connected = false
        XCTAssertEqual(m.tileTooltip(c), "tip")
    }

    func testSearchMatchesNameTitleAndBodyEachWithItsOwnCheckbox() {
        let m = model()
        let rows = m.sidebar!.sections[0].rows
        m.search.text = "paging"
        XCTAssertEqual(m.filteredRows(m.sidebar!.sections[0]).map(\.id), [2], "title")
        m.search.text = "ios"
        XCTAssertEqual(m.filteredRows(m.sidebar!.sections[0]).map(\.id), [2], "name (the project)")
        m.search.inName = false
        XCTAssertTrue(m.filteredRows(m.sidebar!.sections[0]).isEmpty, "name unchecked")
        m.search.text = "headers"
        XCTAssertTrue(m.filteredRows(m.sidebar!.sections[0]).isEmpty, "body unchecked")
        m.search.inBody = true
        XCTAssertEqual(m.filteredRows(m.sidebar!.sections[0]).map(\.id), [1], "body")
        m.search.text = ""
        XCTAssertEqual(m.filteredRows(m.sidebar!.sections[0]).count, rows.count)
        XCTAssertEqual(m.visibleCount(m.sidebar!.sections[0]), 2)
        XCTAssertEqual(m.countText(m.sidebar!.sections[0]), "2")
    }

    func testTimeInStateCountsFromStateSinceAndBodySearchTogglesRowBodies() {
        var r = TaskRow(); r.inStateMs = 120_000; r.stateSinceMs = 5_000_000
        XCTAssertEqual(r.inState(now: 5_090_000), 90_000, "from state_since_ms and the daemon clock")
        XCTAssertEqual(r.inState(now: 4_000_000), 0, "never negative")
        r.stateSinceMs = 0
        XCTAssertEqual(r.inState(now: 9_000_000), 120_000, "an older daemon: its own figure")
        let m = MonitorModel()
        var subscribed = 0
        m.subscribe = { subscribed += 1 }
        m.search.inBody = true
        XCTAssertEqual(subscribed, 0, "no text yet: no bodies needed")
        m.search.text = "x"
        XCTAssertEqual(subscribed, 1, "body search on")
        m.search.text = "xy"
        XCTAssertEqual(subscribed, 1, "still on: no change")
        m.search.inBody = false
        XCTAssertEqual(subscribed, 2, "body search off")
        XCTAssertFalse(m.search.wantsRowBodies)
    }

    func testACappedSectionSaysSoInItsHeaderAndSearchSaysWhereItLooked() {
        let m = MonitorModel()
        var a = TaskRow(); a.id = 9; a.title = "newest"
        var b = TaskRow(); b.id = 8; b.title = "older"
        var sec = SidebarSection(); sec.state = "landed"; sec.title = "Landed"; sec.count = 2000; sec.rows = [a, b]
        XCTAssertTrue(m.isCapped(sec))
        XCTAssertEqual(m.countText(sec), "2 of 2000")
        m.search.text = "newest"
        XCTAssertEqual(m.countText(sec), "1 in newest 2")
    }

    // MARK: text scale

    func testTextScaleStaysInRangeAndIsRemembered() {
        let prefs = MemoryPreferences()
        let m = MonitorModel(preferences: prefs)
        XCTAssertEqual(m.textScale, 1.0)
        for _ in 0..<30 { m.zoomIn() }
        XCTAssertEqual(m.textScale, MonitorModel.scaleRange.upperBound, accuracy: 0.001)
        for _ in 0..<60 { m.zoomOut() }
        XCTAssertEqual(m.textScale, MonitorModel.scaleRange.lowerBound, accuracy: 0.001)
        m.zoomReset()
        XCTAssertEqual(m.textScale, 1.0)
        m.zoomIn(); m.zoomIn()
        XCTAssertEqual(MonitorModel(preferences: prefs).textScale, 1.2, accuracy: 0.001)
    }

    // MARK: updates from the daemon

    func testViewsAndSequenceNumbersArriveFromTheDaemon() {
        let m = MonitorModel()
        var w = Mason_V1_ServerMessage()
        w.welcome = .with { $0.protocol = 1; $0.seq = 9; $0.resume = .snapshot }
        m.apply(w)
        XCTAssertTrue(m.connected)
        var snap = Mason_V1_Snapshot()
        snap.seq = 9
        var hv = Mason_V1_View()
        hv.header = .with { $0.status = "All quiet" }
        snap.views = [hv]
        var sm = Mason_V1_ServerMessage()
        sm.snapshot = snap
        m.apply(sm)
        XCTAssertEqual(m.lastSeq, 9)
        XCTAssertEqual(m.header?.status, "All quiet")
        var ev = Mason_V1_ServerMessage()
        ev.events = .with { $0.events = [.with { $0.seq = 12 }, .with { $0.seq = 13 }] }
        m.apply(ev)
        XCTAssertEqual(m.lastSeq, 13, "what a reconnect will say it last saw")
        // An older number never moves it back.
        var old = Mason_V1_ServerMessage()
        old.view = .with { $0.seq = 5; $0.view = hv }
        m.apply(old)
        XCTAssertEqual(m.lastSeq, 13)
    }

    func testLastViewSeqMovesOnViewsNotOnEvents() {
        let m = MonitorModel()
        var hv = Mason_V1_View()
        hv.header = .with { $0.status = "All quiet" }
        var ev = Mason_V1_ServerMessage()
        ev.events = .with { $0.events = [.with { $0.seq = 12 }] }
        m.apply(ev)
        XCTAssertEqual(m.lastSeq, 12)
        XCTAssertEqual(m.lastViewSeq, 0, "events alone do not mean the views arrived")
        var v = Mason_V1_ServerMessage()
        v.view = .with { $0.seq = 12; $0.view = hv }
        m.apply(v)
        XCTAssertEqual(m.lastViewSeq, 12)
        var old = Mason_V1_ServerMessage()
        old.view = .with { $0.seq = 5; $0.view = hv }
        m.apply(old)
        XCTAssertEqual(m.lastViewSeq, 12, "a stale view never moves it back")
    }

    // MARK: commands (the client sends what the daemon allows; it decides nothing)

    func testCommandsAreBuiltForTheDaemon() {
        let m = MonitorModel()
        var sent: [Mason_V1_Command] = []
        m.sender = { sent.append($0) }
        m.identity = "brian"
        m.cancel(4)
        m.answer(task: 2, "1", cardHash: "abc")
        m.setProviderSessionLimit("claude", 3)
        m.skipTest(5, step: "test")
        XCTAssertEqual(sent.count, 4)
        XCTAssertTrue(sent.allSatisfy { $0.actor == "brian" }, "every command says who sent it")
        if case .cancel(let r)? = sent[0].body { XCTAssertEqual(r.task, 4) } else { XCTFail() }
        if case .answer(let a)? = sent[1].body {
            XCTAssertEqual([a.task, UInt64(a.answer == "1" ? 1 : 0)], [2, 1])
            XCTAssertEqual(a.cardHash, "abc", "an answer carries the hash of the card it answers")
        } else { XCTFail() }
        if case .setLimit(let l)? = sent[2].body { XCTAssertEqual(l.resource, "llm:claude"); XCTAssertEqual(l.units, 3) } else { XCTFail() }
        if case .skip(let s)? = sent[3].body {
            XCTAssertEqual(s.task, 5)
            if case .step(let n)? = s.scope { XCTAssertEqual(n, "test") } else { XCTFail() }
        } else { XCTFail() }
        m.setCompileLimit(5)
        m.setCompileLimit(0)
        if case .setLimit(let l)? = sent[4].body { XCTAssertEqual(l.resource, "compile"); XCTAssertEqual(l.units, 5) } else { XCTFail() }
        if case .setLimit(let l)? = sent[5].body { XCTAssertEqual(l.units, 1, "the stepper never asks for zero compiles") } else { XCTFail() }
    }

    func testSkipAllTestingSendsAnAllTestsSkipTrackedAsItsOwnAction() {
        let m = MonitorModel()
        var sent: [Mason_V1_Command] = []
        m.sender = { sent.append($0) }
        m.makeTestImmune(7)
        XCTAssertEqual(sent.count, 1)
        if case .skip(let s)? = sent[0].body {
            XCTAssertEqual(s.task, 7)
            if case .allTests(let all)? = s.scope { XCTAssertTrue(all) } else { XCTFail("not an all-tests skip") }
        } else { XCTFail() }
        XCTAssertEqual(PendingCommand.describe(sent[0])?.action, "skip_all_tests")
        var step = Mason_V1_Command()
        step.skip = .with { $0.task = 7; $0.step = "test" }
        XCTAssertEqual(PendingCommand.describe(step)?.action, "skip_test")
    }

    func testTheCpuGateStepperSendsASetGateAndStaysWithinTenToAHundred() {
        let m = MonitorModel()
        var sent: [Mason_V1_Command] = []
        m.sender = { sent.append($0) }
        m.setCompileCpuGate(70 + 5)
        m.setCompileCpuGate(0)
        m.setCompileCpuGate(500)
        m.setCompileSettle(-5)
        if case .setGate(let g)? = sent[0].body { XCTAssertEqual(g.name, "compile_cpu_max"); XCTAssertEqual(g.value, 75); XCTAssertFalse(g.reset) } else { XCTFail() }
        if case .setGate(let g)? = sent[1].body { XCTAssertEqual(g.value, 10, "never below 10") } else { XCTFail() }
        if case .setGate(let g)? = sent[2].body { XCTAssertEqual(g.value, 100, "never above 100") } else { XCTFail() }
        if case .setGate(let g)? = sent[3].body { XCTAssertEqual(g.name, "compile_settle_s"); XCTAssertEqual(g.value, 0) } else { XCTFail() }
    }

    func testARefusedGateShowsInLastResult() {
        let m = MonitorModel()
        m.apply(result(id: "m1", ok: false, error: "compile_cpu_max must be from 1 to 100"))
        XCTAssertEqual(m.lastResult, "compile_cpu_max must be from 1 to 100")
    }

    // MARK: what the client shows (the conformance items)

    func testVisibleItemsFollowWhatTheViewsSayAndTheCollapseState() {
        let m = model()
        let ids = Set(m.visibleItems().map(\.id))
        XCTAssertTrue(ids.contains("tile:queued"))
        XCTAssertTrue(ids.contains("row:queued:1") && ids.contains("row:queued:2"))
        XCTAssertFalse(ids.contains("row:failed:3"), "a collapsed section shows no rows")
        m.reveal(state: "failed")
        XCTAssertTrue(m.visibleItems().contains { $0.id == "row:failed:3" && $0.actions == ["cancel", "retry"] })
        let section = m.visibleItems().first { $0.id == "section:failed" }!
        XCTAssertEqual(section.texts.last, "expanded")
    }

    func testDurationsAreAlwaysShown() {
        XCTAssertEqual(Format.duration(ms: 0), "0 s")
        XCTAssertEqual(Format.duration(ms: 42_000), "42 s")
        XCTAssertEqual(Format.duration(ms: 9 * 60_000), "9 min")
        XCTAssertEqual(Format.duration(ms: 3 * 3_600_000 + 10 * 60_000), "3h10")
        XCTAssertEqual(Format.duration(ms: 2 * 3_600_000), "2h")
    }

    func testTheSyspolicydLineShowsTheReadingAndTheLimit() {
        var c = Mason_V1_Compilation()
        XCTAssertNil(c.policyLine, "no gate")
        c.syspolicydMaxPct = 300
        c.syspolicydPct = 640
        XCTAssertEqual(c.policyLine, "syspolicyd 640% — holding compiles over 300%")
        c.syspolicydPct = 20
        XCTAssertEqual(c.policyLine, "syspolicyd 20% — compiles held over 300%")
        let h = HealthSnapshot(json: ##"{"cpu":{"busy_pct":10,"compile_max_pct":50,"syspolicyd_pct":640,"syspolicyd_max_pct":300}}"##)
        XCTAssertEqual(h.policyLine, "syspolicyd 640% — holding compiles over 300%")
        XCTAssertNil(HealthSnapshot(json: ##"{"cpu":{"busy_pct":10,"compile_max_pct":50}}"##).policyLine)
    }

    func testTheHealthPageReadsTheDaemonsResourceReport() {
        let h = HealthSnapshot(json: ##"{"resources":[{"name":"compile","kind":"machine","used":1,"limit":2}],"waiting":[{"label":"#4","explain":"Waiting for compile slot"}],"holders":[{"label":"#3"}]}"##)
        XCTAssertEqual(h.resources, [.init(name: "compile", kind: "machine", used: 1, limit: 2)])
        XCTAssertEqual(h.waiting, ["#4: Waiting for compile slot"])
        XCTAssertEqual(HealthSnapshot(json: "not json").resources, [])
        let c = HealthSnapshot(json: ##"{"cpu":{"busy_pct":71,"compile_max_pct":50}}"##)
        XCTAssertEqual(c.cpuLine, "CPU 71% busy; a compile starts below 50%.")
        XCTAssertEqual(HealthSnapshot(json: ##"{"cpu":{"busy_pct":null,"compile_max_pct":80}}"##).cpuLine, "CPU not readable; a compile starts below 80%.")
        XCTAssertEqual(HealthSnapshot(json: ##"{"cpu":{"busy_pct":20,"compile_max_pct":50,"source":"mach","failed_reads":0}}"##).cpuLine, "CPU 20% busy; a compile starts below 50%.")
        XCTAssertEqual(HealthSnapshot(json: ##"{"cpu":{"busy_pct":100,"compile_max_pct":50,"source":"loadavg","failed_reads":4}}"##).cpuLine, "CPU 100% busy (load average; the CPU reading is missing); a compile starts below 50%.")
        XCTAssertEqual(HealthSnapshot(json: ##"{"cpu":{"busy_pct":100,"compile_max_pct":50,"source":"assumed-busy","failed_reads":4}}"##).cpuLine, "CPU assumed 100% busy (nothing is readable, so new compiles wait); a compile starts below 50%.")
    }

    // ---- versions (Part 15) ----

    private func welcome(version: String = "dev", minProtocol: UInt32 = 1) -> Mason_V1_ServerMessage {
        var w = Mason_V1_Welcome()
        w.protocol = 1
        w.resume = .upToDate
        w.version = version
        w.minProtocol = minProtocol
        var m = Mason_V1_ServerMessage()
        m.welcome = w
        return m
    }

    /// A header saying where the Swift monitor's build is.
    private func update(latest: String, phase: String = "", path: String = "", error: String = "", daemon: String = "", canUpdate: Bool = false, button: String = "", confirm: String = "") -> Mason_V1_ServerMessage {
        var v = Mason_V1_View()
        v.header = .with {
            $0.update = .with {
                $0.daemonText = daemon
                $0.daemonCanUpdate = canUpdate
                $0.daemonButton = button
                $0.daemonConfirm = confirm
                $0.monitors = [
                    .with { $0.kind = "compose"; $0.latest = "other" },
                    .with { $0.kind = "swift"; $0.latest = latest; $0.phase = phase; $0.path = path; $0.error = error },
                ]
            }
        }
        var u = Mason_V1_ViewUpdate()
        u.view = v
        var m = Mason_V1_ServerMessage()
        m.view = u
        return m
    }

    private func owner(_ role: String = "") -> Mason_V1_ServerMessage {
        var w = Mason_V1_Welcome()
        w.protocol = 1
        w.minProtocol = 1
        w.owner = true
        w.role = role
        var m = Mason_V1_ServerMessage()
        m.welcome = w
        return m
    }

    private func result(id: String, ok: Bool, error: String = "") -> Mason_V1_ServerMessage {
        var r = Mason_V1_CommandResult()
        r.id = id
        r.ok = ok
        r.error = error
        var m = Mason_V1_ServerMessage()
        m.result = r
        return m
    }

    /// A monitor started by `make run` has the old commit in MASON_MONITOR_VERSION. The rebuilt
    /// binary must not inherit it, or it reports the old commit and offers the update forever.
    func testARelaunchedMonitorDoesNotInheritTheOldVersion() {
        let env = Relaunch.environment(from: ["MASON_MONITOR_VERSION": "0f45f127", "HOME": "/h", "MASON_SOURCE_DIR": "/s"])
        XCTAssertNil(env["MASON_MONITOR_VERSION"])
        XCTAssertEqual(env, ["HOME": "/h", "MASON_SOURCE_DIR": "/s"])
    }

    func testAMonitorOffersToUpdateOnlyWhenItsOwnSourceMoved() {
        let m = MonitorModel()
        m.onInstall = { _ in }
        m.ownVersion = "aaa111"
        m.apply(owner())
        m.apply(update(latest: "bbb222"))
        XCTAssertTrue(m.updateAvailable)
        m.apply(update(latest: "aaa111"))
        XCTAssertFalse(m.updateAvailable, "the same build")
        m.apply(update(latest: ""))
        XCTAssertFalse(m.updateAvailable, "the daemon has not looked yet")
        m.ownVersion = "dev"
        m.apply(update(latest: "bbb222"))
        XCTAssertFalse(m.updateAvailable, "a development monitor does not nag")
    }

    func testABuildInPlaceShowsItsProgressAndCanBeCancelled() {
        func building(_ f: (inout Mason_V1_MonitorBuild) -> Void) -> Mason_V1_ServerMessage {
            var v = Mason_V1_View()
            v.header = .with {
                $0.update = .with {
                    $0.monitors = [.with { b in b.kind = "swift"; b.latest = "bbb222"; b.phase = "building"; f(&b) }]
                }
            }
            var u = Mason_V1_ViewUpdate()
            u.view = v
            var m = Mason_V1_ServerMessage()
            m.view = u
            return m
        }
        let m = MonitorModel()
        m.onInstall = { _ in }
        m.ownVersion = "aaa111"
        m.apply(owner())
        m.apply(update(latest: "bbb222"))
        m.updateMonitor()
        m.apply(result(id: "update-monitor", ok: true))
        m.apply(building { $0.step = "fetching" })
        XCTAssertTrue(m.canCancelMonitorUpdate)
        XCTAssertEqual(m.updating, "Fetching the new source…")
        m.apply(building { $0.step = "compiling"; $0.done = 12; $0.total = 48; $0.lastLine = "[12/48] Compiling Model.swift" })
        XCTAssertEqual(m.updating, "Compiling 12 of 48… [12/48] Compiling Model.swift")
        m.apply(building { $0.step = "installing" })
        XCTAssertEqual(m.updating, "Installing the new monitor…")
        var failed = Mason_V1_MonitorBuild()
        failed.error = "boom"
        failed.log = "/tmp/x.log"
        XCTAssertEqual(MonitorModel.failureText(failed), "The new monitor did not build: boom (log: /tmp/x.log)")
    }

    func testOnlyTheOwnersDesktopMonitorOnTheSameMachineIsOffered() {
        let m = MonitorModel()
        m.ownVersion = "aaa111"
        m.apply(owner())
        m.apply(update(latest: "bbb222"))
        XCTAssertFalse(m.updateAvailable, "no way to install it (a phone)")
        m.onInstall = { _ in }
        m.apply(owner("owner"))
        XCTAssertFalse(m.updateAvailable, "over the LAN: the build is on another machine")
        var w = owner()
        w.welcome.owner = false
        m.apply(w)
        XCTAssertFalse(m.updateAvailable, "not the owner")
    }

    func testHomeShowsTheDaemonsShortCommit() {
        let m = MonitorModel()
        m.ownVersion = "dev"
        XCTAssertEqual(m.versionLine, "")
        m.apply(welcome(version: "64b3068a5c0ffee1234"))
        XCTAssertTrue(m.versionLine.contains("masond 64b3068a"))
        XCTAssertFalse(m.versionLine.contains("64b3068a5"))
        XCTAssertTrue(m.versionTip.contains("64b3068a5c0ffee1234"))
        XCTAssertTrue(m.versionLine.contains("monitor (unversioned build)"))
        m.ownVersion = "abcdef0123456"
        XCTAssertTrue(m.versionLine.contains("monitor abcdef01"))
        m.apply(update(latest: "x", daemon: "masond is 3 commits behind develop"))
        XCTAssertTrue(m.versionLine.contains("3 commits behind develop"))
        m.apply(welcome(version: "dev"))
        XCTAssertTrue(m.versionLine.contains("masond (unversioned build)"))
    }

    func testTheDaemonButtonIsTheOwnersAndSendsTheUpdate() {
        let m = MonitorModel()
        var sent: [Mason_V1_Command] = []
        m.sender = { sent.append($0) }
        m.apply(update(latest: "x", daemon: "masond is 3 commits behind develop", canUpdate: true))
        XCTAssertEqual(m.daemonUpdateText, "masond is 3 commits behind develop")
        XCTAssertFalse(m.canUpdateDaemon, "not the owner yet")
        m.apply(owner())
        XCTAssertTrue(m.canUpdateDaemon)
        m.updateDaemon()
        XCTAssertEqual(sent.last?.raw.method, "POST")
        XCTAssertEqual(sent.last?.raw.path, "/update")
    }

    func testTheDaemonButtonFollowsTheDaemonsWordsAndAsksBeforeUpdatingNow() {
        let m = MonitorModel()
        var sent: [Mason_V1_Command] = []
        m.sender = { sent.append($0) }
        m.apply(owner())
        m.apply(update(latest: "x", daemon: "behind", canUpdate: true))
        XCTAssertEqual(m.daemonUpdateButton, "Update masond")
        m.apply(update(latest: "x", daemon: "waiting", canUpdate: true, button: "Update now", confirm: "Abandons star #142."))
        XCTAssertEqual(m.daemonUpdateButton, "Update now")
        XCTAssertEqual(m.daemonUpdateConfirm, "Abandons star #142.")
        let before = sent.count
        m.pressUpdateDaemon()
        XCTAssertTrue(m.confirmingDaemonUpdate)
        XCTAssertEqual(sent.count, before, "nothing is sent before the owner confirms")
        m.cancelDaemonUpdate()
        XCTAssertFalse(m.confirmingDaemonUpdate)
        XCTAssertEqual(sent.count, before, "Keep waiting sends nothing")
        m.pressUpdateDaemon()
        m.confirmDaemonUpdate()
        XCTAssertEqual(sent.last?.raw.path, "/update/now")
        XCTAssertEqual(sent.last?.id, "update-daemon")
        // A press never does nothing: a refusal is shown.
        m.apply(result(id: "update-daemon", ok: false, error: "no update is waiting"))
        XCTAssertEqual(m.updateError, "no update is waiting")
    }

    func testTheMonitorButtonFollowsTheBuildAndInstallsItOnce() {
        let m = MonitorModel()
        var installed: [String] = []
        var sent: [Mason_V1_Command] = []
        m.sender = { sent.append($0) }
        m.onInstall = { installed.append($0) }
        m.ownVersion = "aaa111"
        m.apply(owner())
        m.apply(update(latest: "bbb222", phase: "failed", error: "an earlier try"))
        m.updateMonitor()
        XCTAssertEqual(sent.last?.raw.path, "/update/monitor")
        let body = (sent.last?.raw.json.data(using: .utf8))
            .flatMap { try? JSONSerialization.jsonObject(with: $0) as? [String: String] }
        XCTAssertEqual(body?["kind"], "swift")
        XCTAssertEqual(body?["own_version"], "aaa111")
        XCTAssertEqual(body?["own_path"], "")
        XCTAssertNotNil(m.updating)
        m.apply(update(latest: "bbb222", phase: "failed", error: "an earlier try"))
        XCTAssertNotNil(m.updating, "a header from before the daemon answered is not the answer")
        XCTAssertNil(m.updateError)
        m.apply(result(id: "update-monitor", ok: true))
        m.apply(update(latest: "bbb222", phase: "building"))
        XCTAssertEqual(installed, [])
        m.apply(update(latest: "bbb222", phase: "ready", path: "/x/MASON.app"))
        XCTAssertEqual(installed, ["/x/MASON.app"])
        m.apply(update(latest: "bbb222", phase: "ready", path: "/x/MASON.app"))
        XCTAssertEqual(installed, ["/x/MASON.app"], "once")
    }

    private func readyMonitor(busy: String?, installed: @escaping (String) -> Void) -> MonitorModel {
        let m = MonitorModel()
        m.sender = { _ in }
        m.onInstall = installed
        m.restartWouldInterrupt = { busy }
        m.ownVersion = "aaa111"
        m.apply(owner())
        m.apply(update(latest: "bbb222"))
        m.updateMonitor()
        m.apply(result(id: "update-monitor", ok: true))
        m.apply(update(latest: "bbb222", phase: "building"))
        m.apply(update(latest: "bbb222", phase: "ready", path: "/x/MASON.app"))
        return m
    }

    func testAReadyMonitorIsHeldWhileSomethingWouldBeInterrupted() {
        var installed: [String] = []
        let m = readyMonitor(busy: "a New Project in progress") { installed.append($0) }
        XCTAssertEqual(installed, [])
        XCTAssertEqual(m.pendingRestart?.path, "/x/MASON.app")
        XCTAssertEqual(m.pendingRestart?.asking, true)
        XCTAssertTrue(m.restartPromptText?.contains("a New Project in progress") == true)
        m.apply(update(latest: "bbb222", phase: "ready", path: "/x/MASON.app"))
        XCTAssertEqual(installed, [], "another header does not restart it")
        m.restartNow()
        XCTAssertEqual(installed, ["/x/MASON.app"])
        XCTAssertNil(m.pendingRestart)
    }

    func testLaterKeepsTheHeldRestartAvailable() {
        var installed: [String] = []
        let m = readyMonitor(busy: "an unsent chat message") { installed.append($0) }
        m.restartLater()
        XCTAssertEqual(installed, [])
        XCTAssertEqual(m.pendingRestart?.asking, false)
        XCTAssertTrue(m.notificationRows().contains { $0.clientID == "monitor-update" && $0.button == "Restart to update" })
        m.askRestart()
        XCTAssertEqual(m.pendingRestart?.asking, true)
        m.restartLater()
        m.restartNow()
        XCTAssertEqual(installed, ["/x/MASON.app"])
    }

    func testAReadyMonitorInstallsAtOnceWhenNothingIsInProgress() {
        var installed: [String] = []
        let m = readyMonitor(busy: nil) { installed.append($0) }
        XCTAssertEqual(installed, ["/x/MASON.app"])
        XCTAssertNil(m.pendingRestart)
    }

    func testAnOpenNewProjectDraftCountsAsInterruptible() {
        let m = MonitorModel()
        XCTAssertNil(m.localInterruption)
        m.newProject = NewProjectState()
        XCTAssertNotNil(m.localInterruption)
        m.newProject = nil
        m.chatComposer.draft = "half a thought"
        XCTAssertNotNil(m.localInterruption)
    }

    func testAMonitorBuildThatStopsSaysWhyAndCanBeTriedAgain() {
        let m = MonitorModel()
        m.sender = { _ in }
        m.onInstall = { _ in }
        m.ownVersion = "aaa111"
        m.apply(owner())
        m.apply(update(latest: "bbb222"))
        m.updateMonitor()
        m.apply(result(id: "update-monitor", ok: true))
        m.apply(update(latest: "bbb222", phase: "failed", error: "swift build failed"))
        XCTAssertNil(m.updating)
        XCTAssertTrue(m.updateError?.contains("swift build failed") == true)
        XCTAssertTrue(m.updateAvailable, "the button comes back")
        // The daemon took over mid-build: the new one knows nothing about it.
        m.updateMonitor()
        m.apply(result(id: "update-monitor", ok: true))
        m.apply(update(latest: "bbb222", phase: ""))
        XCTAssertNil(m.updating)
        XCTAssertTrue(m.updateError?.contains("restarted") == true)
        // The connection went before the daemon answered.
        m.updateMonitor()
        XCTAssertNotNil(m.updating)
        m.apply(owner())
        XCTAssertNil(m.updating)
        // The daemon refused.
        m.updateMonitor()
        m.apply(result(id: "update-monitor", ok: false, error: "already being built"))
        XCTAssertEqual(m.updateError, "already being built")
    }

    func testAMonitorTooOldForTheProtocolIsReadOnlyAndSaysWhy() {
        let m = MonitorModel()
        var sent = 0
        m.sender = { _ in sent += 1 }
        m.apply(welcome(minProtocol: 1))
        m.cancel(3)
        XCTAssertEqual(sent, 1)
        XCTAssertNil(m.readOnlyReason)
        m.apply(welcome(minProtocol: 3))
        XCTAssertNotNil(m.readOnlyReason)
        XCTAssertTrue(m.readOnlyReason!.contains("protocol 2") && m.readOnlyReason!.contains("3 or newer"))
        m.cancel(3)
        m.answer(task: 1, "yes", cardHash: "x")
        XCTAssertEqual(sent, 1, "nothing is sent while read-only")
        XCTAssertTrue(m.lastResult?.hasPrefix("Read-only:") ?? false)
        // A daemon that serves it again lifts the restriction.
        m.apply(welcome(minProtocol: 1))
        XCTAssertNil(m.readOnlyReason)
        m.cancel(3)
        XCTAssertEqual(sent, 2)
    }

    // ---- the pipeline editor (Part 18) ----

    private func editorView() -> Mason_V1_EditorView {
        var e = Mason_V1_EditorView()
        e.project = "web"
        e.lanes = [("developing", "Developing"), ("testing", "Testing")].map { c, t in .with { $0.category = c; $0.title = t } }
        e.nodes = [
            .with { $0.name = "develop"; $0.kind = "agent"; $0.category = "developing"; $0.isStart = true; $0.summary = "deep" },
            .with { $0.name = "test"; $0.kind = "test"; $0.category = "testing"; $0.summary = "unit"; $0.problems = ["needs a bound"] },
        ]
        e.edges = [
            .with { $0.from = "develop"; $0.to = "test"; $0.kind = "next" },
            .with { $0.from = "test"; $0.to = "develop"; $0.kind = "on_red"; $0.bound = 2 },
        ]
        e.grid = .with { $0.columns = ["development", "test_step"]; $0.rows = [.with { $0.suite = "unit"; $0.level = "unit"; $0.cells = [false, true] }] }
        e.problems = ["suite.x: odd"]
        e.dirty = true
        e.canUndo = true
        e.changes = ["adds step `lint`"]
        return e
    }

    func testTheEditorsItemsAreWhatTheViewSays() {
        let items = Dictionary(uniqueKeysWithValues: editorView().items().map { ($0.id, $0) })
        XCTAssertEqual(items["node:develop"]?.texts, ["develop", "agent", "developing", "deep", "start"])
        XCTAssertEqual(items["node:test"]?.texts, ["test", "test", "testing", "unit", "needs a bound"])
        XCTAssertEqual(items["edge:test:on_red:develop"]?.texts, ["test", "develop", "on red", "at most 2 times"])
        XCTAssertEqual(items["edge:develop:next:test"]?.texts, ["develop", "test", "next"])
        XCTAssertEqual(items["grid:unit"]?.texts, ["unit", "unit", "test step"])
        XCTAssertEqual(items["problem:0"]?.texts, ["suite.x: odd"])
        XCTAssertEqual(items["lane:testing"]?.texts, ["Testing"])
        XCTAssertEqual(items["draft"]?.actions, ["apply", "discard", "simulate", "undo"].sorted())
        XCTAssertEqual(items["change:0"]?.texts, ["adds step `lint`"])
        var clean = editorView(); clean.dirty = false; clean.canUndo = false; clean.canRedo = true
        XCTAssertEqual(clean.items().first { $0.id == "draft" }?.actions, ["redo", "simulate"])
    }

    func testEditsAreSentAsTheOperationsTheDaemonTakes() {
        let m = MonitorModel()
        var sent: [Mason_V1_Command] = []
        m.sender = { sent.append($0) }
        m.project = "web"
        m.editorOp(["op": "move", "step": "develop", "x": 10, "y": 20])
        m.editorCall("undo")
        XCTAssertEqual(sent.map { $0.raw.method }, ["POST", "POST"])
        XCTAssertEqual(sent.map { $0.raw.path }, ["/projects/web/editor/op", "/projects/web/editor/undo"])
        let body = try! JSONSerialization.jsonObject(with: Data(sent[0].raw.json.utf8)) as! [String: Any]
        XCTAssertEqual(body["op"] as? String, "move")
        XCTAssertEqual(body["x"] as? Int, 10)
        // Selecting a step re-subscribes (so the inspector arrives).
        var subscribed = 0
        m.subscribe = { subscribed += 1 }
        m.selectStep("test")
        XCTAssertEqual(m.editorStep, "test")
        XCTAssertEqual(subscribed, 1)
    }

    // MARK: answers and approvals by clicking (Stage 20)

    func card(hash: String = "h1") -> Mason_V1_DecisionCard {
        .with {
            $0.ask = "One hour or one day?"
            $0.why = "The ticket is silent."
            $0.options = [.with { $0.label = "One hour"; $0.recommended = true }, .with { $0.label = "One day" }]
            $0.evidence = ["the ticket says tokens expire"]
            $0.hash = hash
        }
    }

    func ownerModel(owner: Bool = true) -> (MonitorModel, () -> [Mason_V1_Command]) {
        let m = MonitorModel()
        var sent: [Mason_V1_Command] = []
        m.sender = { sent.append($0) }
        m.identity = "brian"
        var w = Mason_V1_ServerMessage()
        w.welcome = .with { $0.protocol = 1; $0.owner = owner }
        m.apply(w)
        return (m, { sent })
    }

    func testAnsweringByOptionSendsTheNumberAndTheCardsHash() {
        let (m, sent) = ownerModel()
        m.answer(task: 2, "1", cardHash: card().hash)
        guard case .answer(let a)? = sent()[0].body else { return XCTFail() }
        XCTAssertEqual([a.answer, a.cardHash], ["1", "h1"])
        XCTAssertEqual(sent()[0].actor, "brian", "the owner's identity goes with it")
    }

    func testOtherTextIsSentAsFreeTextTrimmedAndNeverWhenBlank() {
        let (m, sent) = ownerModel()
        XCTAssertNil(otherAnswer("  \n "))
        let text = otherAnswer("  use two hours\nplease \n")!
        m.answer(task: 2, text, cardHash: "h1")
        guard case .answer(let a)? = sent()[0].body else { return XCTFail() }
        XCTAssertEqual(a.answer, "use two hours\nplease")
        XCTAssertEqual(a.cardHash, "h1")
    }

    func testAStaleCardHashIsSentAsItWasAndTheRefusalIsShown() {
        let (m, sent) = ownerModel()
        // The card on screen is the old one; the hash goes as the card said, and the daemon decides.
        m.answer(task: 2, "1", cardHash: card(hash: "old").hash)
        guard case .answer(let a)? = sent()[0].body else { return XCTFail() }
        XCTAssertEqual(a.cardHash, "old")
        var r = Mason_V1_ServerMessage()
        r.result = .with { $0.id = "m1"; $0.ok = false; $0.status = 409; $0.error = "stale: that card has changed" }
        m.apply(r)
        XCTAssertEqual(m.lastResult, "stale: that card has changed", "the card shows the refusal")
    }

    func testArrowsMoveTheSelectionAndReturnPicksIt() {
        var s = OptionSelection(count: 3, recommended: 1)
        XCTAssertEqual(s.answer, "2", "it starts on the recommended option")
        s.down(); XCTAssertEqual(s.answer, "3")
        s.down(); XCTAssertEqual(s.answer, "3", "it stops at the end")
        s.up(); s.up(); s.up(); XCTAssertEqual(s.answer, "1")
        var none = OptionSelection(count: 2)
        XCTAssertNil(none.answer, "nothing is picked until a key is pressed")
        none.up(); XCTAssertEqual(none.answer, "2")
        XCTAssertEqual(otherBoxKey(shift: false), .send)
        XCTAssertEqual(otherBoxKey(shift: true), .newline)
    }

    func testSpaceTogglesAndReturnSendsTheCheckedSet() {
        var s = MultiSelection(count: 4, recommended: 1)
        XCTAssertNil(s.answer, "nothing is checked until Space")
        s.toggle(); XCTAssertEqual(s.answer, "2", "Space checks the highlighted option")
        s.down(); s.down(); s.toggle(); XCTAssertEqual(s.answer, "2,4")
        s.toggle(0); XCTAssertEqual(s.answer, "1,2,4", "a click checks that option, in card order")
        s.toggle(); XCTAssertEqual(s.answer, "2,4", "Space on a checked option unchecks it")
        let before = s
        s.toggle(9); XCTAssertEqual(s, before, "a box that is not there changes nothing")
        var none = MultiSelection(count: 2)
        none.toggle(); XCTAssertNil(none.answer, "no highlight, nothing to toggle")
        XCTAssertNil(otherAnswer("  \n"), "a blank Other box sends nothing")
    }

    func testAMultiSelectCardOffersSendToTheOwnerOnly() {
        var c = card()
        c.multiSelect = true
        XCTAssertEqual(c.item(task: 7).actions, ["option:1", "option:2", "other", "send"])
        XCTAssertEqual(c.item(task: 7, owner: false).actions, [])
        XCTAssertEqual(card().item(task: 7).actions, ["option:1", "option:2", "other"])
    }

    func approval(hold: Bool) -> Mason_V1_Approval {
        .with {
            $0.kind = hold ? "hold" : "approval"
            $0.waitingFor = "Your approval of a change to MASON's own rules"
            $0.lines = ["touches crates/testing/src/verdict.rs (verdict logic)"]
            $0.diffHash = hold ? "abc123" : ""
            $0.branch = "mason/scratch/t3"
            $0.diffCommand = "git diff main...mason/scratch/t3"
        }
    }

    func testApproveSendsTheDiffHashShownForAHoldAndAPlainApproveOtherwise() {
        let (m, sent) = ownerModel()
        m.approve(3, approval(hold: true))
        m.approve(4, approval(hold: false))
        guard case .approveHold(let h)? = sent()[0].body else { return XCTFail() }
        XCTAssertEqual([h.task, UInt64(h.diffHash == "abc123" ? 1 : 0)], [3, 1])
        guard case .approve(let p)? = sent()[1].body else { return XCTFail() }
        XCTAssertEqual(p.task, 4)
        XCTAssertEqual(p.priority, MonitorModel.defaultApprovalPriority)
        XCTAssertEqual(p.priority, "normal")
    }

    func reviewObjection() -> Mason_V1_Approval {
        var a = approval(hold: true)
        a.kind = "review-objection"
        a.review = .with {
            $0.verdict = "object"
            $0.model = "strong-model"
            $0.summary = "It lowers the weakening scan's threshold."
            $0.concerns = ["The threshold drops from 3 to 1", "No test covers it"]
            $0.recommendation = "Send it back and keep the threshold."
        }
        return a
    }

    func testAReviewObjectionCardShowsTheSummaryConcernsAndRecommendationAndOffersSendBack() {
        let it = reviewObjection().item(task: 3)
        XCTAssertEqual(Array(it.texts[1...4]), ["It lowers the weakening scan's threshold.", "The threshold drops from 3 to 1", "No test covers it", "Send it back and keep the threshold."])
        XCTAssertEqual(it.actions, ["approve", "reject", "send_back"])
        XCTAssertEqual(reviewObjection().item(task: 3, owner: false).actions, [])
        XCTAssertEqual(approval(hold: true).item(task: 3).actions, ["approve", "reject"])
    }

    func testSendBackSendsARetryCarryingTheReviewersConcerns() {
        let (m, sent) = ownerModel()
        m.sendBack(3, reviewObjection())
        guard case .retry(let r)? = sent()[0].body else { return XCTFail() }
        XCTAssertEqual(r.task, 3)
        XCTAssertTrue(r.message.contains("The threshold drops from 3 to 1"))
        XCTAssertTrue(r.message.contains("It recommends: Send it back and keep the threshold."))
    }

    func testAnApprovedReviewIsAQuietLine() {
        let v = Mason_V1_ReviewView.with { $0.verdict = "approve"; $0.model = "strong-model"; $0.summary = "Adds a field." }
        XCTAssertEqual(v.quietLine, "protected change approved by reviewer (strong-model): Adds a field.")
    }

    func testRejectSendsTheReason() {
        let (m, sent) = ownerModel()
        m.reject(3, reason: "too broad")
        guard case .reject(let r)? = sent()[0].body else { return XCTFail() }
        XCTAssertEqual([r.task, UInt64(r.reason == "too broad" ? 1 : 0)], [3, 1])
    }

    /// Task 4302: an answered card that waits says what was picked and offers only a change of mind.
    func testACardThatWaitsOffersTheOtherOptionsAndStoppingTheWait() {
        let (m, sent) = ownerModel()
        var c = card()
        c.waiting = .with { $0.option = 1; $0.tasks = [9]; $0.text = "Option 1 chosen, waits for #9 to land" }
        let item = c.item(task: 3)
        XCTAssertTrue(item.texts.contains("Option 1 chosen, waits for #9 to land"))
        XCTAssertEqual(Set(item.actions), ["option:2", "other", "drop_wait"])
        XCTAssertTrue(c.isChosen(0))
        XCTAssertFalse(c.isChosen(1))
        XCTAssertFalse(card().isChosen(0))
        XCTAssertTrue(c.item(task: 3, owner: false).actions.isEmpty)
        m.dropWait(task: 3)
        guard case .answer(let a)? = sent()[0].body else { return XCTFail("no answer command") }
        XCTAssertTrue(a.cancelWait)
        XCTAssertEqual(a.task, 3)
        XCTAssertEqual(a.answer, "")
        XCTAssertEqual(m.pendingLabel(task: 3, action: "answer"), "Dropping the wait…")
    }

    func homeWith(card c: Mason_V1_DecisionCard?, approval a: Mason_V1_Approval?) -> Mason_V1_ServerMessage {
        var item = Mason_V1_AttentionItem()
        item.task = row(3, state: "needs_attention")
        if let c { item.card = c }
        if let a { item.approval = a }
        var v = Mason_V1_View()
        v.home = .with { $0.attention = [item] }
        var msg = Mason_V1_ServerMessage()
        msg.view = .with { $0.seq = 1; $0.view = v }
        return msg
    }

    func testTheOwnerSeesTheButtonsAndANonOwnerSeesTheCardAndNone() {
        for owner in [true, false] {
            let (m, _) = ownerModel(owner: owner)
            m.apply(homeWith(card: card(), approval: approval(hold: true)))
            let items = m.visibleItems()
            let c = items.first { $0.id == "card:3" }!
            let a = items.first { $0.id == "approval:3" }!
            XCTAssertTrue(c.texts.contains("1. One hour (recommended)") && c.texts.contains("the ticket says tokens expire"))
            XCTAssertTrue(a.texts.contains("diff abc123") && a.texts.contains("git diff main...mason/scratch/t3"))
            XCTAssertEqual(c.actions, owner ? ["option:1", "option:2", "other"] : [])
            XCTAssertEqual(a.actions, owner ? ["approve", "reject"] : [])
            XCTAssertEqual(m.canAct, owner)
        }
    }

    func testClickingTheAttentionCountOpensTheFirstTaskThatNeedsYou() {
        let (m, _) = ownerModel()
        m.openFirstNeedingYou()
        XCTAssertEqual(m.page, .home, "nothing to open: stay on home")
        var h = Mason_V1_ServerMessage()
        h.view = .with { $0.seq = 2; $0.view = .with { $0.header = .with { $0.attention = 1 } } }
        m.apply(h)
        m.apply(homeWith(card: card(), approval: nil))
        m.openFirstNeedingYou()
        XCTAssertEqual(m.page, .task(3))
    }

    // MARK: graph layout

    private let masonEdges: [GraphLayout.BackEdge] = [
        .init(fromX: 440, toX: 240, labeled: true), .init(fromX: 640, toX: 240, labeled: true)]

    func testGraphNothingClippedLeft() {
        let h = GraphLayout.horizontal(nodeXs: [40, 240, 440, 640], backEdges: masonEdges, viewport: 0)
        XCTAssertGreaterThanOrEqual(h.left + h.dx, 0)
        XCTAssertGreaterThanOrEqual(h.right + h.dx + GraphLayout.pad, 0)
        XCTAssertLessThanOrEqual(h.right + h.dx, h.width)
    }

    func testGraphCenteredWhenViewportWider() {
        let h = GraphLayout.horizontal(nodeXs: [40, 240, 440, 640], backEdges: masonEdges, viewport: 2000)
        XCTAssertEqual(h.width, 2000)
        XCTAssertEqual(h.left + h.dx, h.width - (h.right + h.dx), accuracy: 0.5)
    }

    func testGraphWiderThanViewportKeepsPad() {
        let h = GraphLayout.horizontal(nodeXs: [0, 2000], backEdges: [.init(fromX: 2000, toX: 0, labeled: true)], viewport: 500)
        XCTAssertEqual(h.dx, GraphLayout.pad - h.left)
        XCTAssertEqual(h.left + h.dx, GraphLayout.pad)
    }

    func testTheLandingViewCarriesOneTrackerLinePerProject() {
        let m = MonitorModel()
        var l = LandingView()
        l.trackers = [
            "mason: tracker off; issues are not imported, add [tracker] to /c/projects/mason.toml",
            "web: tracker stopped: HTTP 404 (/c/projects/web.toml)",
        ]
        var v = Mason_V1_View()
        v.body = .landing(l)
        m.apply(v)
        XCTAssertEqual(m.landing?.trackers.count, 2)
        XCTAssertTrue(m.landing?.trackers[0].contains("tracker off") ?? false)
        XCTAssertTrue(m.landing?.trackers[1].contains("stopped: HTTP 404") ?? false)
    }

    func testGraphNegativeLayoutX() {
        let h = GraphLayout.horizontal(nodeXs: [-300, 100], backEdges: [], viewport: 0)
        XCTAssertGreaterThanOrEqual(h.left + h.dx, 0)
    }

    // MARK: reconnecting after a daemon restart

    func testReconnectPauseSchedule() {
        var p = ReconnectPolicy()
        XCTAssertEqual((0..<7).map { _ in p.nextPause() }, [1, 2, 4, 8, 10, 10, 10])
        p.reset()
        XCTAssertEqual(p.nextPause(), 1)
    }

    func testDaemonInfoReplacesOnPortPidOrStartTime() {
        let a = DaemonInfo(port: 7423, pid: 5, startedMs: 100)
        XCTAssertFalse(DaemonInfo(port: 7423, pid: 5, startedMs: 100).replaces(a))
        XCTAssertTrue(DaemonInfo(port: 7424, pid: 5, startedMs: 100).replaces(a))
        XCTAssertTrue(DaemonInfo(port: 7423, pid: 6, startedMs: 100).replaces(a))
        XCTAssertTrue(DaemonInfo(port: 7423, pid: 5, startedMs: 101).replaces(a))
    }

    func testDiscoveryReadsPidAndStartTime() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("disc-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        try Data(#"{"pid": 41, "port": 7423, "started_ms": 99}"#.utf8).write(to: dir.appendingPathComponent("daemon.json"))
        let got = Discovery.info(arguments: ["--data-dir", dir.path], environment: [:])
        XCTAssertEqual(got, DaemonInfo(port: 7423, pid: 41, startedMs: 99))
        XCTAssertEqual(Discovery.info(arguments: ["--port", "9"], environment: [:]), DaemonInfo(port: 9))
    }

    @MainActor
    final class FakeSocket: MonitorSocket {
        var port: UInt16 = 0
        var sent: [String] = []
        var inbox: [String] = []
        var waiter: CheckedContinuation<String, Error>?
        var closed = false
        var refusalCode: Int?
        var refusal: Int? { refusalCode }
        func open(port: UInt16) { self.port = port }
        func send(_ text: String) async throws {
            if closed { throw URLError(.networkConnectionLost) }
            sent.append(text)
        }
        func receive() async throws -> String {
            if closed { throw URLError(.networkConnectionLost) }
            if !inbox.isEmpty { return inbox.removeFirst() }
            return try await withCheckedThrowingContinuation { waiter = $0 }
        }
        func push(_ text: String) {
            if let w = waiter { waiter = nil; w.resume(returning: text) } else { inbox.append(text) }
        }
        func close() {
            closed = true
            waiter?.resume(throwing: URLError(.networkConnectionLost))
            waiter = nil
        }
    }

    func welcomeJSON() throws -> String {
        var w = Mason_V1_Welcome()
        w.version = "test"
        var m = Mason_V1_ServerMessage()
        m.welcome = w
        return try m.jsonString()
    }

    func waitUntil(_ what: String, _ f: @escaping () -> Bool) async {
        for _ in 0..<300 {
            if f() { return }
            try? await Task.sleep(nanoseconds: 10_000_000)
        }
        XCTFail("timed out waiting for \(what)")
    }

    func connection(_ model: MonitorModel, info: @escaping () -> DaemonInfo?, sockets: Box<[FakeSocket]>, stallAfter: TimeInterval = 15) -> MonitorConnection {
        var t = ConnectionTiming()
        t.policy = ReconnectPolicy(scale: 0.01)
        t.watchEvery = 0.02
        t.pingEvery = 0.05
        t.stallAfter = stallAfter
        return MonitorConnection(model: model, discover: info, timing: t, makeSocket: {
            let s = FakeSocket()
            sockets.value.append(s)
            return s
        })
    }

    final class Box<T> { var value: T; init(_ v: T) { value = v } }

    func testFramesAreDecodedOffTheMainThreadAndAppliedInOrder() async throws {
        final class Log: @unchecked Sendable {
            private let lock = NSLock()
            private var onMain: [Bool] = []
            func note(_ b: Bool) { lock.lock(); onMain.append(b); lock.unlock() }
            var all: [Bool] { lock.lock(); defer { lock.unlock() }; return onMain }
        }
        let log = Log()
        let model = MonitorModel()
        var seen: [String] = []
        model.onResult = { seen.append($0.id) }
        let sockets = Box<[FakeSocket]>([])
        var t = ConnectionTiming()
        t.policy = ReconnectPolicy(scale: 0.01)
        t.watchEvery = 0.02
        t.pingEvery = 0.05
        let c = MonitorConnection(model: model, discover: { DaemonInfo(port: 7423, pid: 1, startedMs: 10) }, timing: t, makeSocket: {
            let s = FakeSocket()
            sockets.value.append(s)
            return s
        }, decode: { text in
            log.note(Thread.isMainThread)
            return MonitorConnection.jsonDecoder(text)
        })
        c.start()
        await waitUntil("the socket") { sockets.value.count == 1 }
        for i in 1...20 {
            var r = Mason_V1_CommandResult()
            r.id = "r\(i)"
            r.ok = true
            var m = Mason_V1_ServerMessage()
            m.result = r
            sockets.value[0].push(try m.jsonString())
        }
        await waitUntil("all results") { seen.count == 20 }
        c.stop()
        XCTAssertEqual(seen, (1...20).map { "r\($0)" })
        XCTAssertEqual(log.all.count, 20)
        XCTAssertFalse(log.all.contains(true), "decoding never runs on the main thread")
    }

    func testAHundredProgressUpdatesWhileBusyNeverPublishTheSidebar() {
        let m = model()
        var c = cell(done: 1, total: 400, totalSrc: .sourceReported)
        c.step = "develop"
        m.sidebar?.sections[0].rows[0].progress = [c]
        var scheduled: [@MainActor () -> Void] = []
        m.scheduleProgressFlush = { scheduled.append($0) }
        let sub = ChangeCounter { _ = m.sidebar }
        for i in 1...100 {
            var p = Mason_V1_StepProgress()
            p.task = 1
            var n = c
            n.done = UInt32(i)
            p.progress = n
            m.apply(.with { $0.stepProgress = p })
        }
        let revision = m.sidebarRevision
        XCTAssertEqual(sub.count, 0, "nothing is published while the frame is not due")
        XCTAssertEqual(scheduled.count, 1, "one flush is asked for, not one per message")
        scheduled[0]()
        XCTAssertEqual(sub.count, 0, "live progress never assigns the sidebar")
        XCTAssertEqual(m.sidebarRevision, revision)
        XCTAssertEqual(m.progressCells(task: 1).first?.done, 100)
        XCTAssertEqual(m.sidebar?.sections[0].rows[0].progress.first?.done, 1, "the view's own cells are untouched")
        sub.cancel()
    }

    func testDropThenChangedDaemonJsonReconnectsWithoutARelaunch() async throws {
        let model = MonitorModel()
        let sockets = Box<[FakeSocket]>([])
        var current = DaemonInfo(port: 7423, pid: 1, startedMs: 10)
        let c = connection(model, info: { current }, sockets: sockets)
        c.start()
        await waitUntil("the first socket") { sockets.value.count == 1 }
        sockets.value[0].push(try welcomeJSON())
        await waitUntil("connected") { model.connected }
        model.lastSeq = 7
        // The daemon restarts on another port: the file changes, the socket drops.
        current = DaemonInfo(port: 9000, pid: 2, startedMs: 20)
        sockets.value[0].close()
        await waitUntil("a second socket") { sockets.value.count == 2 }
        XCTAssertFalse(model.connected)
        XCTAssertTrue(model.reconnecting, "shown as reconnecting, not an error")
        XCTAssertEqual(sockets.value[1].port, 9000)
        await waitUntil("hello") { !sockets.value[1].sent.isEmpty }
        XCTAssertTrue(sockets.value[1].sent[0].contains("\"lastSeq\":\"7\""), "resumes from the last sequence number: \(sockets.value[1].sent[0])")
        sockets.value[1].push(try welcomeJSON())
        await waitUntil("connected again") { model.connected }
        XCTAssertFalse(model.reconnecting)
        c.stop()
    }

    func testAChangedPidWhileConnectedReconnectsFromTheLastSeq() async throws {
        let model = MonitorModel()
        let sockets = Box<[FakeSocket]>([])
        var current = DaemonInfo(port: 7423, pid: 1, startedMs: 10)
        let c = connection(model, info: { current }, sockets: sockets)
        c.start()
        await waitUntil("the first socket") { sockets.value.count == 1 }
        sockets.value[0].push(try welcomeJSON())
        await waitUntil("connected") { model.connected }
        model.lastSeq = 12
        current = DaemonInfo(port: 7423, pid: 2, startedMs: 30)  // an update on the same port
        await waitUntil("a second socket") { sockets.value.count == 2 }
        XCTAssertTrue(sockets.value[0].closed)
        await waitUntil("hello") { !sockets.value[1].sent.isEmpty }
        XCTAssertTrue(sockets.value[1].sent[0].contains("\"lastSeq\":\"12\""))
        c.stop()
    }

    func testAStalledDaemonShowsReconnectingNotAnError() async throws {
        let model = MonitorModel()
        let sockets = Box<[FakeSocket]>([])
        let c = connection(model, info: { DaemonInfo(port: 7423, pid: 1, startedMs: 10) }, sockets: sockets, stallAfter: 0.15)
        c.start()
        await waitUntil("the first socket") { sockets.value.count == 1 }
        sockets.value[0].push(try welcomeJSON())
        await waitUntil("connected") { model.connected }
        // Silence: not even a Pong.
        await waitUntil("a second socket") { sockets.value.count == 2 }
        XCTAssertTrue(sockets.value[0].closed)
        XCTAssertTrue(sockets.value[0].sent.contains { $0.contains("ping") }, "it asked before giving up")
        XCTAssertTrue(model.reconnecting)
        XCTAssertNil(model.lastResult, "no error is shown")
        c.stop()
    }

    func testARefusedUpgradeSaysTheMonitorIsTooOldNotDaemonDown() async throws {
        let model = MonitorModel()
        let sockets = Box<[FakeSocket]>([])
        let c = connection(model, info: { DaemonInfo(port: 7423, pid: 1, startedMs: 10) }, sockets: sockets)
        c.start()
        await waitUntil("the first socket") { sockets.value.count >= 1 }
        sockets.value[0].refusalCode = 401
        sockets.value[0].close()
        await waitUntil("refused") { model.refusedStatus == 401 }
        XCTAssertFalse(model.reconnecting)
        XCTAssertFalse(model.daemonDown)
        model.announcer.check(now: Date().addingTimeInterval(daemonDownAfter * 10))
        XCTAssertFalse(model.announcer.daemonDown, "a refusal does not count toward daemon down")
        let rows = model.allNotificationRows()
        XCTAssertTrue(rows.contains { $0.text.contains("too old") && $0.text.contains("update the monitor") })
        XCTAssertFalse(rows.contains { $0.text.contains("Daemon down") || $0.text.contains("reconnecting") })
        c.stop()
    }

    func testNoAnswerAtAllIsStillDaemonDown() {
        let model = MonitorModel()
        model.disconnected(now: Date().addingTimeInterval(-60))
        model.announcer.check(now: Date())
        XCTAssertTrue(model.announcer.daemonDown)
        XCTAssertNil(model.refusedStatus)
    }

    func testNoDaemonJsonYetKeepsRetrying() async throws {
        let model = MonitorModel()
        let sockets = Box<[FakeSocket]>([])
        var current: DaemonInfo? = nil
        let c = connection(model, info: { current }, sockets: sockets)
        c.start()
        await waitUntil("reconnecting") { model.reconnecting }
        XCTAssertTrue(sockets.value.isEmpty)
        current = DaemonInfo(port: 7423, pid: 1, startedMs: 1)
        await waitUntil("a socket") { sockets.value.count == 1 }
        c.stop()
    }

    // MARK: readable plan

    func planView(numbers: [String] = ["0", "1"]) -> Mason_V1_PlanView {
        var v = Mason_V1_PlanView()
        v.summaryParagraphs = ["First.", "Second `x`."]
        v.stepsAreList = true
        v.steps = ["do a\nmore a", "do b"]
        v.stepNumbers = numbers
        v.files = ["a.rs", "b.rs"]
        v.criteria = ["it works"]
        var e = Mason_V1_PlanExtra()
        e.label = "Risks"
        e.value = "- one"
        v.other = [e]
        v.raw = "{\"summary\":\"First.\"}"
        return v
    }

    func testPlanCopyAsTextKeepsTheAgentsNumbers() {
        let t = PlanText.copyAsText(planView())
        XCTAssertEqual(t, """
        ## Summary

        First.

        Second `x`.

        ## Steps

        0. do a
           more a
        1. do b

        ## Files (2)

        - `a.rs`
        - `b.rs`

        ## Acceptance criteria (1)

        - [ ] it works

        ## Other

        ### Risks

        - one

        """)
        XCTAssertFalse(t.contains("{"))
    }

    func testPlanCopyAsTextBulletsAndUnreadable() {
        var v = planView(numbers: [])
        XCTAssertTrue(PlanText.copyAsText(v).contains("- do a\n  more a\n- do b"))
        XCTAssertNil(PlanText.marker(Mason_V1_PlanView(), 0))
        XCTAssertEqual(PlanText.marker(v, 0), "•")
        v = Mason_V1_PlanView()
        v.raw = "not json"
        v.note = "n"
        XCTAssertEqual(PlanText.copyAsText(v), "not json")
    }

    func testPlanExpandRule() {
        XCTAssertTrue(PlanText.expandedByDefault(stepCount: 0))
        XCTAssertTrue(PlanText.expandedByDefault(stepCount: 9))
        XCTAssertFalse(PlanText.expandedByDefault(stepCount: 10))
        XCTAssertFalse(PlanText.expandedByDefault(stepCount: 25))
    }

    // MARK: live progress (s49)

    func cell(unit: String = "tests", done: UInt32, total: UInt32 = 0, doneSrc: ProgressSource = .sourceReported,
              totalSrc: ProgressSource = .sourceNone, low: UInt32 = 0) -> ProgressCell {
        var c = ProgressCell()
        c.step = "develop"
        c.state = .part
        c.run = 1
        c.unit = unit
        c.done = done
        c.total = total
        c.doneSource = doneSrc
        c.totalSource = totalSrc
        c.totalLow = low
        c.staleAfterMs = 300_000
        return c
    }

    func testCountTextFollowsTheRuleForNumbers() {
        XCTAssertEqual(cell(done: 212, total: 340, totalSrc: .sourceReported).countText, "212 of 340 tests, 62%")
        XCTAssertEqual(cell(unit: "lines", done: 5, total: 7, doneSrc: .sourceCounted, totalSrc: .sourceCounted).countText, "5 of 7 lines, 71%")
        XCTAssertEqual(cell(done: 400, total: 340, totalSrc: .sourceReported).countText, "400 of 340 tests, 100%")
        let h = cell(unit: "lines", done: 1240, total: 2400, doneSrc: .sourceCounted, totalSrc: .sourceHistory, low: 1800)
        XCTAssertEqual(h.countText, "1,240 lines, usually 1,800 to 2,400")
        XCTAssertNil(h.percent)
        XCTAssertEqual(cell(unit: "tool calls", done: 37).countText, "37 tool calls")
        XCTAssertEqual(cell(done: 3, total: 0, totalSrc: .sourceReported).countText, "3 tests")
        XCTAssertEqual(Format.countText(unit: "", done: 0, doneSource: .sourceNone, total: 0, totalSource: .sourceNone, totalLow: 0), "")
    }

    func testCellFill() {
        XCTAssertEqual(cell(done: 3, total: 7, totalSrc: .sourceReported).fill, .proportional(3.0 / 7.0))
        XCTAssertEqual(cell(done: 10, total: 40, totalSrc: .sourceHistory).fill, .typical(0.25))
        XCTAssertEqual(cell(done: 50, total: 40, totalSrc: .sourceHistory).fill, .typical(1))
        XCTAssertEqual(cell(done: 10).fill, .outline)
    }

    func testStaleRuleAndTimeText() {
        XCTAssertEqual(Format.timeText(now: 10_000, moved: 6_000, afterMs: 300_000), "updated 4 s ago")
        XCTAssertEqual(Format.timeText(now: 400_000, moved: 40_000, afterMs: 300_000), "no output for 6 min")
        XCTAssertEqual(Format.timeText(now: 300_000, moved: 40_000, afterMs: 300_000), "updated 4 min ago")
        XCTAssertFalse(Format.isStale(now: 300_000, moved: 0, afterMs: 1))
        XCTAssertFalse(Format.isStale(now: 1_300_000, moved: 1_000_000, afterMs: 300_000))
        XCTAssertTrue(Format.isStale(now: 1_300_001, moved: 1_000_000, afterMs: 300_000))
        XCTAssertEqual(Format.group(1_234_567), "1,234,567")
    }

    func testSpokenLabelHasCountAndPercentButNoClock() {
        var c = cell(unit: "plan steps", done: 3, total: 7, totalSrc: .sourceReported)
        c.step = "develop"
        c.updatedAtMs = 1_000
        XCTAssertEqual(c.spokenLabel, "develop, running, 3 of 7 plan steps, 42 percent")
        XCTAssertEqual(cell(unit: "tool calls", done: 37).spokenLabel, "develop, running, 37 tool calls")
        var f = c; f.state = .filled
        XCTAssertEqual(f.spokenLabel, "develop, finished")
    }

    func testStepProgressUpdatesTheRowAndAnchorsTheClock() {
        let m = model()
        var d = TaskDetailView()
        var r = row(1, state: "developing")
        var c = cell(done: 1, total: 4, totalSrc: .sourceReported)
        c.step = "develop"
        r.progress = [c]
        d.row = r
        m.taskDetail = d
        m.sidebar?.sections[0].rows[0].progress = [c]
        var p = Mason_V1_StepProgress()
        p.task = 1
        var n = c
        n.done = 3
        p.progress = n
        p.nowMs = 5_000_000
        p.log = ["a", "b"]
        let at = Date(timeIntervalSince1970: 1_000)
        m.apply(progress: p, local: at)
        XCTAssertEqual(m.progress.detail.cells?.first?.done, 3)
        XCTAssertEqual(m.progressCells(task: 1).first?.done, 3)
        XCTAssertEqual(m.liveLog, ["a", "b"])
        // The daemon's clock is 4,999,000 ms ahead of this device's at the anchor, and then counts up.
        XCTAssertEqual(m.daemonNow(at), 5_000_000)
        XCTAssertEqual(m.daemonNow(at.addingTimeInterval(7)), 5_007_000)
        // The log keeps its last 40 lines.
        var q = p
        q.log = (0..<60).map { "l\($0)" }
        m.apply(progress: q, local: at)
        XCTAssertEqual(m.liveLog.count, 40)
        XCTAssertEqual(m.liveLog.last, "l59")
        // A waiting step's push keeps the wait's words, so the view that follows changes nothing.
        var waiting = n
        waiting.state = .hatched
        waiting.label = "Waiting for compile slot"
        var h = p
        h.progress = waiting
        m.apply(progress: h, local: at)
        XCTAssertEqual(m.progressCells(task: 1).first, waiting)
        XCTAssertEqual(m.progress.detail.cells?.first, waiting)
        m.sidebar?.sections[0].rows[0].progress = [waiting]
        m.progress.resetAll()
        XCTAssertEqual(m.progressCells(task: 1).first, waiting)
    }

    func testAProgressPushForOneTaskLeavesOtherRowsEqualAndHighFrequencyStateOutOfTheSidebar() {
        let m = model()
        var c = cell(done: 1, total: 4, totalSrc: .sourceReported)
        c.step = "develop"
        m.sidebar?.sections[0].rows[0].progress = [c]
        m.sidebar?.sections[0].rows[1].progress = [c]
        let other = m.sidebar!.sections[0].rows[1]
        let sub = ChangeCounter { _ = m.sidebar }
        let liveSub = ChangeCounter { _ = m.live.lastSeq; _ = m.live.liveLog }
        var p = Mason_V1_StepProgress()
        p.task = 1
        var n = c
        n.done = 3
        p.progress = n
        p.nowMs = 5_000_000
        m.apply(progress: p)
        XCTAssertEqual(m.sidebar?.sections[0].rows[1], other, "task 2's row is untouched")
        XCTAssertEqual(m.progressCells(task: 1).first?.done, 3)
        XCTAssertEqual(m.progressCells(task: 2).first?.done, 1)
        XCTAssertEqual(sub.count, 0)
        // A sequence bump and a log line change the live state and not the sidebar.
        m.lastSeq = 99
        p.log = ["x"]
        p.progress = Mason_V1_ProgressCell()
        m.apply(progress: p)
        XCTAssertEqual(sub.count, 0)
        XCTAssertGreaterThan(liveSub.count, 0)
        sub.cancel()
        liveSub.cancel()
    }

    /// Decision 0851: replaces the UI-level "progress views were drawn" count. A push for one task
    /// fires only that task's observable entry; no other entry and not the sidebar.
    func testAProgressPushFiresOnlyItsTasksProgressEntry() {
        let m = model()
        var c = cell(done: 1, total: 4, totalSrc: .sourceReported)
        c.step = "develop"
        m.sidebar?.sections[0].rows[0].progress = [c]
        m.sidebar?.sections[0].rows[1].progress = [c]
        let e1 = m.progress.entry(1)
        let e2 = m.progress.entry(2)
        let one = ChangeCounter { _ = e1.cells }
        let two = ChangeCounter { _ = e2.cells }
        let side = ChangeCounter { _ = m.sidebar }
        var p = Mason_V1_StepProgress()
        p.task = 1
        var n = c
        n.done = 3
        p.progress = n
        p.nowMs = 5_000_000
        m.apply(progress: p)
        XCTAssertEqual(one.count, 1)
        XCTAssertEqual(two.count, 0)
        XCTAssertEqual(side.count, 0)
        XCTAssertEqual(e1.cells?.first?.done, 3)
        one.cancel()
        two.cancel()
        side.cancel()
    }

    func testASidebarViewAfterProgressShowsTheViewsCellsNotStaleOnes() {
        let m = model()
        var c = cell(done: 1, total: 4, totalSrc: .sourceReported)
        c.step = "develop"
        m.sidebar?.sections[0].rows[0].progress = [c]
        var p = Mason_V1_StepProgress()
        p.task = 1
        var n = c
        n.done = 3
        p.progress = n
        m.apply(progress: p)
        XCTAssertEqual(m.progressCells(task: 1).first?.done, 3)
        var sb = m.sidebar!
        var fresh = c
        fresh.done = 2
        sb.sections[0].rows[0].progress = [fresh]
        m.apply(Mason_V1_View.with { $0.sidebar = sb })
        XCTAssertNil(m.progress.cells(1))
        XCTAssertEqual(m.progressCells(task: 1).first?.done, 2)
    }

    func testSidebarEntriesAreIdentifiedByWhatTheyAreNotWhereTheyAre() {
        let m = model()
        func ids() -> [String] { m.sidebarEntries.map(\.id) }
        let before = ids()
        XCTAssertEqual(Set(before).count, before.count)
        XCTAssertTrue(before.contains("r:2"))
        // Task 1 moves to another section: row 2 keeps its identity.
        var s = m.sidebar!
        let moved = s.sections[0].rows.remove(at: 0)
        s.sections[1].rows.insert(moved, at: 0)
        m.sidebar = s
        let after = ids()
        XCTAssertTrue(after.contains("r:2"))
        XCTAssertFalse(after.contains("r:1"), "the failed section is collapsed")
        m.reveal(state: "failed")
        XCTAssertTrue(ids().contains("r:1"))
        XCTAssertTrue(ids().contains("r:2"))
    }

    func testProgressItemsHaveNoClockText() {
        var c = cell(done: 212, total: 340, totalSrc: .sourceReported)
        c.message = "running the api suite"
        c.updatedAtMs = 1_000_000
        let t = c.progressTexts(now: 1_004_000)
        XCTAssertEqual(t.first, "212 of 340 tests, 62%")
        XCTAssertFalse(t.contains { $0.contains(" ago") })
        XCTAssertFalse(t.contains("silent"))
        XCTAssertTrue(c.progressTexts(now: 1_400_000).contains("silent"))
    }

    // MARK: live tokens (s76)

    func testTokensShowCompactlyAndNothingWhenNoneWereReported() {
        var c = cell(done: 5)
        XCTAssertEqual(c.tokensCompact, "", "no tokens: nothing shown, never zero")
        XCTAssertFalse(c.progressTexts(now: 1_000_000).contains { $0.hasPrefix("tokens") || $0.hasPrefix("input") })
        var t = Mason_V1_TokenLine()
        t.hasInput_p = true; t.input = 4
        t.hasOutput_p = true; t.output = 988
        t.hasCacheRead_p = true; t.cacheRead = 7664
        t.hasCacheWrite_p = true; t.cacheWrite = 4503
        c.tokens = t
        XCTAssertEqual(c.tokensCompact, "12.2k in, 988 out")
        let texts = c.progressTexts(now: 1_000_000)
        XCTAssertTrue(texts.contains("tokens 12.2k in, 988 out"))
        XCTAssertTrue(texts.contains("cache read 7,664"))
        XCTAssertFalse(texts.contains { $0.hasPrefix("cost") }, "cost only when reported")
        t.hasCost_p = true; t.costUsd = 0.0123
        c.tokens = t
        XCTAssertTrue(c.progressTexts(now: 1_000_000).contains("cost $0.0123"))
        XCTAssertEqual(Format.compactCount(999_949), "999.9k")
        XCTAssertEqual(Format.compactCount(1_234_567), "1.2M")
        var out = Mason_V1_TokenLine()
        out.hasOutput_p = true; out.output = 5
        XCTAssertEqual(Format.tokensCompact(out), "5 out")
    }

    // MARK: sidebar width and pinned area

    func testSidebarWidthDefaultsToTheToken() {
        XCTAssertEqual(MonitorModel().sidebarWidth, 300)
    }

    func testSidebarWidthIsClampedWhenSet() {
        let m = MonitorModel()
        m.setSidebarWidth(10)
        XCTAssertEqual(m.sidebarWidth, 220)
        m.setSidebarWidth(5000)
        XCTAssertEqual(m.sidebarWidth, 640)
        m.setSidebarWidth(410)
        XCTAssertEqual(m.sidebarWidth, 410)
    }

    func testAStoredWidthIsRestoredAndClamped() {
        let prefs = MemoryPreferences()
        let a = MonitorModel(preferences: prefs)
        a.setSidebarWidth(450)
        XCTAssertEqual(MonitorModel(preferences: prefs).sidebarWidth, 450)
        prefs.setDouble(9000, for: "sidebarWidth")
        XCTAssertEqual(MonitorModel(preferences: prefs).sidebarWidth, 640)
        prefs.setDouble(1, for: "sidebarWidth")
        XCTAssertEqual(MonitorModel(preferences: prefs).sidebarWidth, 220)
    }

    func testTextZoomScalesTheStoredWidthUpToTheCapAndNotTheStoredValue() {
        let m = MonitorModel()
        m.setSidebarWidth(400)
        XCTAssertEqual(m.panelWidth(scale: 1.0), 400)
        XCTAssertEqual(m.panelWidth(scale: 1.2), 480, accuracy: 0.001)
        XCTAssertEqual(m.panelWidth(scale: 2.4), 600, accuracy: 0.001)
        XCTAssertEqual(m.sidebarWidth, 400)
    }

    func testThePanelGivesWayBeforeTheMainView() {
        XCTAssertEqual(MonitorModel.fit(desired: 500, available: 1200, scale: 1), 500)
        XCTAssertEqual(MonitorModel.fit(desired: 500, available: 800, scale: 1), 800 - 360 - 8)
        XCTAssertEqual(MonitorModel.fit(desired: 500, available: 400, scale: 1), 220, "the floor wins")
        XCTAssertEqual(MonitorModel.fit(desired: 300, available: 400, scale: 2), 330, "the floor scales with zoom")
    }

    func testHomeAndSearchAreNotInTheScrollingEntries() {
        let m = model()
        XCTAssertEqual(MonitorModel.sidebarPinnedIds, ["sidebar:home", "search"])
        let es = m.sidebarEntries
        XCTAssertGreaterThan(es.count, 4)
        if case .header = es.first! {} else { XCTFail("sections come first") }
        let links = es.compactMap { e -> String? in if case .pageLink(let t, _) = e { return t } else { return nil } }
        XCTAssertEqual(links, ["Landing", "Timeline", "LLM Providers", "Pipeline", "Health", "Settings"])
        XCTAssertEqual(es.suffix(6).count, 6)
    }

    func testATileTargetResolvesToASectionInTheScrollingEntries() {
        let m = model()
        m.reveal(state: "failed")
        let i = m.scrollIndex(forState: m.scrollTarget!)
        XCTAssertNotNil(i)
        if case .header(let s) = m.sidebarEntries[i!] { XCTAssertEqual(s.state, "failed") } else { XCTFail() }
        XCTAssertNil(m.scrollIndex(forState: "nope"))
    }

    // MARK: releasing and adding blockers (s75)

    func heldRow() -> TaskRow {
        var r = row(11, state: "queued", actions: ["cancel", "block", "unblock"])
        r.blockers = [8, 9]
        r.blockerLinks = [
            .with { $0.task = 8; $0.state = "canceled"; $0.origin = "from GitHub"; $0.actions = ["release", "revive"] },
            .with { $0.task = 9; $0.state = "failed"; $0.origin = "set by you"; $0.actions = ["release", "retry"] },
        ]
        return r
    }

    func testAHeldTaskShowsEachBlockerWithItsOriginAndTheOwnersActions() {
        for owner in [true, false] {
            let (m, _) = ownerModel(owner: owner)
            var d = TaskDetailView()
            d.row = heldRow()
            m.taskDetail = d
            m.go(.task(11))
            let items = m.visibleItems()
            let b8 = items.first { $0.id == "blocker:11:8" }!
            let b9 = items.first { $0.id == "blocker:11:9" }!
            XCTAssertEqual(b8.texts, ["#8", "canceled", "from GitHub"])
            XCTAssertEqual(b9.texts, ["#9", "failed", "set by you"])
            XCTAssertEqual(b8.actions, owner ? ["release", "revive"] : [])
            XCTAssertEqual(b9.actions, owner ? ["release", "retry"] : [])
            XCTAssertEqual(items.first { $0.id == "add-blocker:11" }!.actions, owner ? ["add_blocker"] : [])
        }
    }

    func testReleaseAddBlockerAndReviveSendTheOwnersCommands() {
        let (m, sent) = ownerModel()
        // masond answers each before the next click (a task with a command pending takes no second one).
        func answered() {
            var r = Mason_V1_CommandResult(); r.id = sent().last!.id; r.ok = false; r.error = "no"
            var sm = Mason_V1_ServerMessage(); sm.result = r; m.apply(sm)
        }
        m.release(11, blocker: 8); answered()
        m.addBlocker(11, after: 5); answered()
        m.revive(8)
        guard case .unblock(let u)? = sent()[0].body else { return XCTFail() }
        XCTAssertEqual([u.task, u.from[0]], [11, 8])
        guard case .block(let b)? = sent()[1].body else { return XCTFail() }
        XCTAssertEqual([b.task, b.after[0]], [11, 5])
        guard case .revive(let r)? = sent()[2].body else { return XCTFail() }
        XCTAssertEqual(r.task, 8)
        XCTAssertTrue(sent().allSatisfy { $0.actor == "brian" })
    }

    func testTheTaskPickerOffersLiveTasksThatAreNotAlreadyBlockers() {
        let m = model()
        var sb = SidebarView()
        sb.sections = [
            section("queued", rows: [heldRow(), row(12, state: "queued"), row(8, state: "queued")]),
            section("failed", rows: [row(13, state: "failed")]),
            section("landed", rows: [row(14, state: "landed")]),
        ]
        m.sidebar = sb
        XCTAssertEqual(m.blockerCandidates(for: heldRow()).map { $0.id }, [12])
    }

    func testAWorkflowLineNamesEachStateThatHasJobsAndFailedIsKept() {
        var j = Mason_V1_JobCounts()
        j.queued = 1; j.running = 1; j.succeeded = 2; j.failed = 1; j.runningNames = ["build"]
        XCTAssertEqual(
            Format.jobsText(name: "macOS", jobs: j),
            "macOS: 5 jobs · 1 queued · 1 running (build) · 2 passed · 1 failed")
        var one = Mason_V1_JobCounts()
        one.succeeded = 1
        XCTAssertEqual(Format.jobsText(name: "CI", jobs: one), "CI: 1 job · 1 passed")
    }

    // MARK: tile tint follows the shown task

    func testTileShowsCurrentTaskForProposedAndStuck() {
        for state in ["proposed", "needs_attention"] {
            let m = model()
            var c = StateCount()
            c.state = state
            c.count = 2
            c.wantsYou = true
            var sb = SidebarView()
            sb.sections = [section(state, rows: [row(1, state: state), row(2, state: state)]), section("queued", rows: [row(3, state: "queued")])]
            m.sidebar = sb
            XCTAssertFalse(m.tileShowsCurrentTask(c), "\(state) on Home")
            m.go(.task(3))
            XCTAssertFalse(m.tileShowsCurrentTask(c), "\(state): a task in another state")
            m.go(.task(1))
            XCTAssertTrue(m.tileShowsCurrentTask(c), "\(state): first task")
            m.go(.task(2))
            XCTAssertTrue(m.tileShowsCurrentTask(c), "\(state): second task")
            m.goHome()
            XCTAssertFalse(m.tileShowsCurrentTask(c), "\(state) back on Home")
            m.go(.task(2))
            var after = SidebarView()
            after.sections = [section(state, rows: [row(1, state: state)]), section("queued", rows: [row(2, state: "queued"), row(3, state: "queued")])]
            m.sidebar = after
            XCTAssertFalse(m.tileShowsCurrentTask(c), "\(state): the shown task left the state")
        }
    }

    func testActiveHeaderCountsWorkingAndWaiting() {
        func agent(_ task: UInt64, _ state: String, _ place: String = "") -> Mason_V1_ActiveModel {
            var a = Mason_V1_ActiveModel(); a.task = task; a.state = state; a.place = place; return a
        }
        XCTAssertNil(ActiveSummary.header([]), "the page then says Nothing is running.")
        let active = [agent(1, "working"), agent(2, "working")]
            + (3...7).map { agent($0, "waiting_check", "github") }
        XCTAssertEqual(ActiveSummary.header(active), "7 agents: 2 working, 5 waiting on GitHub checks")
        XCTAssertEqual(ActiveSummary.header([agent(1, "")]), "1 agent: 1 working")
        XCTAssertEqual(ActiveSummary.state(agent(3, "waiting_check", "github")), "waiting on a GitHub check")
        var r = Mason_V1_RemoteSummary()
        r.checks = 7; r.testSteps = 4; r.debts = 2
        var gha = Mason_V1_PoolUse(); gha.name = "gha"; gha.used = 13; gha.limit = 16
        var mac = Mason_V1_PoolUse(); mac.name = "gha-macos"; mac.used = 2; mac.limit = 4
        r.pools = [gha, mac]
        XCTAssertEqual(ActiveSummary.github(r), "13 of 16 runners: 7 checks, 4 test steps, 2 debts; macOS 2 of 4")
        XCTAssertNil(ActiveSummary.github(nil))
    }

    func testAgentQueuedForARunnerIsNeverSaidToBeHere() {
        var q = Mason_V1_ActiveModel()
        q.task = 1; q.state = "waiting_check"; q.place = "github"; q.queue = "a GitHub runner"
        q.summary = "check 2 (unit queued) queued for a GitHub runner, 3rd in line, 5 min"
        var s = Mason_V1_ActiveModel()
        s.task = 2; s.state = "waiting_slot"; s.queue = "an LLM session"
        s.summary = "check 2 finished (green); waiting for an LLM session, 2nd in line, 31 min"
        var h = Mason_V1_ActiveModel()
        h.task = 3; h.state = "waiting_check"; h.place = "here"
        XCTAssertEqual(ActiveSummary.state(q), q.summary)
        XCTAssertEqual(ActiveSummary.state(s), s.summary)
        XCTAssertEqual(
            ActiveSummary.header([q, s, h]),
            "3 agents: 1 waiting on checks here, 1 queued for a check, 1 waiting for a slot")
    }
}
