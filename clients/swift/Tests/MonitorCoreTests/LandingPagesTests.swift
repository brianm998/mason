// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest

@testable import MonitorCore

/// The batch view, batch history and debt page rules (#1571): pure, nothing rendered.
final class LandingPagesTests: XCTestCase {
    private func node(_ round: UInt32, _ tasks: [UInt64], red: Bool, parent: Int32, why: String = "") -> Mason_V1_SplitNode {
        .with { $0.round = round; $0.tasks = tasks; $0.red = red; $0.parent = parent; $0.why = why }
    }

    /// A batch that split twice: [1..4] red, half [1,2] red, half [3,4] green, [1] green, [2] red.
    static func splitTwice() -> [Mason_V1_SplitNode] {
        [
            .with { $0.round = 1; $0.tasks = [1, 2, 3, 4]; $0.red = true; $0.parent = -1; $0.why = "lint failed" },
            .with { $0.round = 2; $0.tasks = [1, 2]; $0.red = true; $0.parent = 0 },
            .with { $0.round = 2; $0.tasks = [3, 4]; $0.red = false; $0.parent = 0 },
            .with { $0.round = 3; $0.tasks = [1]; $0.red = false; $0.parent = 1 },
            .with { $0.round = 3; $0.tasks = [2]; $0.red = true; $0.parent = 1; $0.why = "blamed" },
        ]
    }

    /// 120 batches, newest (120) first, in pages of 20.
    static func historyPage(_ before: UInt64, limit: UInt32 = 20) -> Mason_V1_BatchHistory {
        let top: Int = before == 0 ? 120 : Int(before) - 1
        let low: Int = max(1, top - Int(limit) + 1)
        var page = Mason_V1_BatchHistory()
        page.project = "mason"
        var id = top
        while id >= low {
            var h = Mason_V1_BatchHistoryLine()
            h.id = UInt64(id); h.project = "mason"; h.phase = id % 2 == 0 ? "landed" : "parked"; h.finished = true
            h.taskCount = 3; h.startedMs = 1000; h.finishedMs = 61_000
            page.batches.append(h)
            id -= 1
        }
        page.nextBefore = low > 1 ? UInt64(low) : 0
        return page
    }

    /// One debt in each state.
    static func debts() -> [Mason_V1_DebtLine] {
        let states = ["owed", "queued for a runner", "running", "failed last attempt", "deferred"]
        return states.enumerated().map { i, s in
            .with { $0.id = UInt64(i + 1); $0.task = UInt64(10 + i); $0.scope = "tests:all"; $0.reason = "r\(i)"; $0.status = "open"
                $0.state = s; $0.createdMs = 1000
                if s == "failed last attempt" { $0.attempts = 2; $0.lastAttemptMs = 5000; $0.lastResult = "red" } }
        }
    }

    func testSplitTreeNestsHalvesUnderTheirParent() {
        let t = LandingPages.splitTree(Self.splitTwice())
        XCTAssertEqual(t.map(\.index), [0, 1, 3, 4, 2])
        XCTAssertEqual(t.map(\.depth), [0, 1, 2, 2, 1])
        XCTAssertEqual(t[0].text, "Round 1: #1 #2 #3 #4, red: lint failed")
        XCTAssertEqual(t[2].text, "Round 3 (half): #1, green")
    }

    func testSplitTreeKeepsRunsWithBadParents() {
        let t = LandingPages.splitTree([node(1, [1], red: true, parent: 5), node(2, [2], red: false, parent: 0)])
        XCTAssertEqual(t.map(\.depth), [0, 1])
        let cyc = LandingPages.splitTree([node(1, [1], red: true, parent: 1), node(2, [2], red: true, parent: 0)])
        XCTAssertEqual(cyc.count, 2)
    }

    func testHistoryPagesLoadAll120WithoutRepeats() {
        var s = LandingPagesState()
        var req = s.beginHistory("mason")
        XCTAssertEqual(req.before, 0)
        var pages = 0
        while true {
            s.apply(Self.historyPage(req.before))
            pages += 1
            guard let next = s.beginMore() else { break }
            req = next
        }
        XCTAssertEqual(pages, 6)
        XCTAssertEqual(s.history.count, 120)
        XCTAssertEqual(s.history.first?.id, 120)
        XCTAssertEqual(s.history.last?.id, 1)
        XCTAssertFalse(s.canLoadMore)
        s.apply(Self.historyPage(0))  // a late repeat adds nothing
        XCTAssertEqual(s.history.count, 120)
    }

    func testNoSecondRequestWhileOneIsInFlightAndOtherProjectsAreDropped() {
        var s = LandingPagesState()
        _ = s.beginHistory("mason")
        XCTAssertNil(s.beginMore())
        var other = Self.historyPage(0); other.project = "star"
        s.apply(other)
        XCTAssertTrue(s.history.isEmpty)
    }

    func testHistoryRowColourAndText() {
        let p = Self.historyPage(0).batches
        XCTAssertEqual(LandingPages.outcomeClass(p[0]), "good")
        XCTAssertEqual(LandingPages.outcomeClass(p[1]), "bad")
        XCTAssertEqual(LandingPages.durationText(p[0], now: 99_000), "1 min")
        var live = p[0]; live.finished = false; live.phase = "verifying"
        XCTAssertEqual(LandingPages.outcomeClass(live), "neutral")
        XCTAssertEqual(LandingPages.countsText(.with { $0.taskCount = 5; $0.landedCount = 4; $0.parkedCount = 1 }), "5 tasks, landed 4, parked 1")
    }

    func testDebtRowsShowStateAndServicing() {
        let ds = Self.debts()
        let rows = ds.map { LandingPages.debtRow($0, now: 11_000) }
        for (d, r) in zip(ds, rows) {
            XCTAssertTrue(r.contains(d.state), r)
            XCTAssertTrue(r.contains("#\(d.id)"))
        }
        XCTAssertTrue(rows[0].contains("never tried"))
        XCTAssertTrue(rows[3].contains("tried 2 times, last red 6 s ago"), rows[3])
    }

    func testDebtActionsFollowOwnerAndAbility() {
        XCTAssertEqual(LandingPages.debtActions(canAct: true, isOwner: true), ["pay", "waive"])
        XCTAssertEqual(LandingPages.debtActions(canAct: true, isOwner: false), ["pay"])
        XCTAssertEqual(LandingPages.debtActions(canAct: false, isOwner: true), [])
    }

    func testWaiveNeedsAReasonAndAWaivedDebtIsDropped() {
        let d = Self.debts()[0]
        XCTAssertEqual(LandingPages.waiveConfirm(d, reason: "  "), "")
        XCTAssertFalse(LandingPages.waiveConfirm(d, reason: "obsolete").isEmpty)
        var s = LandingPagesState()
        s.setDebts(Self.debts())
        XCTAssertEqual(s.debts?.count, 5)
        s.drop(debt: 3)
        XCTAssertEqual(s.debts?.map(\.id), [1, 2, 4, 5])
        var paid = Self.debts(); paid[0].status = "waived"
        s.setDebts(paid)
        XCTAssertEqual(s.debts?.count, 4)
        s.setDebts([])
        XCTAssertEqual(LandingPages.nothingOwed("mason"), "Nothing is owed for mason.")
    }

    func testAnswersDecodeFromTheDaemonJson() {
        let h = LandingPages.decode(Mason_V1_BatchHistory.self, #"{"project":"mason","batches":[{"id":9,"phase":"landed","finished":true,"extra":1}],"next_before":9}"#)
        XCTAssertEqual(h?.batches.first?.id, 9)
        XCTAssertEqual(h?.nextBefore, 9)
        XCTAssertNil(LandingPages.decode(Mason_V1_DebtList.self, "not json"))
    }

    func testLiveBatchKeepsRefreshing() {
        var d = Mason_V1_BatchDetail(); d.found = true; d.batch.phase = "landed"; d.finishedMs = 5
        XCTAssertFalse(LandingPages.isLive(d))
        d.batch.running = true
        XCTAssertTrue(LandingPages.isLive(d))
        XCTAssertTrue(LandingPages.isLive(nil))
    }

    func testBatchSizeAndHeadline() {
        var b = Mason_V1_BatchLine(); b.id = 7; b.project = "p"; b.phase = "verifying"
        b.tasks = Array(1...12)
        XCTAssertEqual(LandingCardText.batchSizeText(b), "12 tasks")
        b.tasks = [1]
        XCTAssertEqual(LandingCardText.batchSizeText(b), "1 task")
        b.tasks = []
        XCTAssertEqual(LandingCardText.batchSizeText(b, rows: 3), "3 tasks")
        b.tasks = Array(1...12)
        var d = Mason_V1_BatchDetail(); d.batch = b
        XCTAssertTrue(LandingPages.headline(d).contains("· 12 tasks"))
    }

    func testPayNoticeReadsQueuedPaidAndNotPaid() {
        XCTAssertEqual(LandingPages.payNotice(#"{"queued":true,"ahead":2,"detail":"queued: 2 ahead of it"}"#), "Queued: 2 ahead.")
        XCTAssertEqual(LandingPages.payNotice(#"{"paid":true}"#), "Paid.")
        XCTAssertEqual(LandingPages.payNotice(#"{"paid":false}"#), "Not paid.")
    }

    /// A running batch with something for every section of the page (#4281).
    static func fullBatch() -> Mason_V1_BatchDetail {
        var b = Mason_V1_BatchLine()
        b.id = 9; b.project = "mason"; b.running = true; b.phase = "verifying"; b.stateText = "running suites"
        b.cardText = "Red in tests, finding the cause"; b.cardProgress = 0.4
        b.severity = "stuck"; b.severityReason = "no runner"; b.etaText = "lands ~07:25 if green"
        b.tasks = [1, 2, 3]; b.landed = [1]; b.parked = [2]; b.splitRound = 2; b.verifyRound = 2; b.roundLimit = 4
        b.lastProgressMs = 120_000; b.rankText = "running 1st of 2"; b.planNote = "picked without conflicts"
        b.suites = [.with { $0.name = "cargo"; $0.place = "GitHub"; $0.done = 5; $0.total = 9 }]
        b.keptApart = [.with { $0.task = 7; $0.text = "#7: predicted conflict with #1" }]
        var d = Mason_V1_BatchDetail()
        d.found = true; d.batch = b; d.waitingOn = "a runner"; d.waitingMs = 240_000
        d.members = (1...3).map { n in .with { $0.task = UInt64(n); $0.title = "Title \(n)"; $0.standing = "standing \(n)" } }
        d.redTests = [.with { $0.suite = "cargo"; $0.name = "a::b" }]
        d.fixLive = .with { $0.kind = "repair session"; $0.elapsedMs = 180_000; $0.turns = 12; $0.lastTool = "editing crates/core/src/access.rs" }
        d.fixResults = [.with { $0.round = 1; $0.attempt = 1; $0.outcome = "still red"; $0.files = ["a.rs", "b.rs"]; $0.summary = "Tried a fix." }]
        d.rungs = [.with { $0.round = 1; $0.name = "bisect"; $0.members = [1, 2]; $0.verdict = "red" }]
        d.steps = [.with { $0.id = "forming"; $0.name = "forming"; $0.state = "done"; $0.enteredMs = 1000; $0.leftMs = 2000 }]
        d.suiteRuns = [.with { $0.suite = "cargo"; $0.scope = "whole" }]
        d.splits = splitTwice()
        d.resolverRuns = [.with { $0.task = 3; $0.files = ["landing.rs"]; $0.outcome = "resolved"; $0.ms = 180_000 }]
        d.note = "a note"; d.baseTip = String(repeating: "a", count: 40); d.head = String(repeating: "b", count: 40)
        return d
    }

    func testBatchPageSectionsAreInOrderAndEmptyOnesAreLeftOut() {
        let d = Self.fullBatch()
        XCTAssertEqual(LandingPages.batchSections(d), LandingPages.BatchSection.allCases)
        var bare = Mason_V1_BatchDetail()
        bare.batch.id = 4; bare.batch.phase = "landed"
        XCTAssertEqual(LandingPages.batchSections(bare), [.header])
        var done = d; done.batch.running = false
        XCTAssertFalse(LandingPages.batchSections(done).contains(.steps))
        XCTAssertFalse(LandingPages.batchSections(done).contains(.happening))

        XCTAssertTrue(LandingPages.isWideBatchPage(width: 800, compact: false))
        XCTAssertFalse(LandingPages.isWideBatchPage(width: 799, compact: false))
        XCTAssertFalse(LandingPages.isWideBatchPage(width: 1200, compact: true))
        let wide = LandingPages.batchColumns(LandingPages.batchSections(d), wide: true)
        XCTAssertEqual(wide.left, [.happening, .tasks, .redTests, .repairs])
        XCTAssertEqual(wide.right, [.stepTimes, .suiteRuns, .split, .why, .links])
        let narrow = LandingPages.batchColumns(LandingPages.batchSections(d), wide: false)
        XCTAssertEqual(narrow.left, wide.left + wide.right)
        XCTAssertTrue(narrow.right.isEmpty)

        XCTAssertEqual(LandingPages.happeningLines(d),
                       ["Waiting for a runner for 4 min", "Round 2 of at most 4", "Nothing reported for 2 min"])

        // Split: grouped, and a task in the landing view keeps its item.
        let mine: Mason_V1_TaskLanding = .with { $0.task = 3; $0.batch = 9; $0.status = "in_batch"; $0.title = "From the view" }
        let groups = LandingPages.batchTasks(d, landing: [mine])
        XCTAssertEqual(groups.map(\.label), ["Landed", "Parked", "Still verifying (round 2)"])
        XCTAssertEqual(groups[2].items.first?.title, "From the view")
        XCTAssertEqual(groups[2].items.first?.standing, "standing 3")
        XCTAssertEqual(groups[0].items.first?.title, "Title 1")
        // A finished batch: number, title and standing.
        let over = LandingPages.batchTasks(done, landing: [])
        XCTAssertEqual(over.last?.label, "Not landed")
        let card = over[0].items[0]
        XCTAssertEqual(LandingCards.extras(card), "standing 1")
        XCTAssertEqual(LandingCards.taskContent(card).key, "#1")
        XCTAssertEqual(LandingCards.taskContent(card).title, "Title 1")
        XCTAssertEqual(LandingCards.taskContent(card).status, "done")
    }

    func testRepairsAndResolverRunsAreShownInWords() {
        let d = Self.fullBatch()
        XCTAssertEqual(LandingPages.liveRepairLines(d.fixLive),
                       ["Repair session running for 3 min, 12 turns", "Now editing crates/core/src/access.rs"])
        XCTAssertEqual(LandingPages.repairLines(d.fixResults[0]),
                       ["Repair, round 1, attempt 1: still red", "Files: a.rs, b.rs", "Tried a fix."])
        XCTAssertEqual(LandingPages.rungText(d.rungs[0]), "Round 1, bisect (#1 #2): red")
        XCTAssertEqual(LandingPages.rungText(.with { $0.round = 2; $0.name = "fix-base" }),
                       "Round 2, check of the base: no verdict yet")
        XCTAssertEqual(LandingPages.resolverText(d.resolverRuns[0]),
                       "Conflict resolver on #3: resolved, landing.rs, 3 min")
    }

    func testAnOlderDaemonsBatchStillHasAHeader() {
        var d = Mason_V1_BatchDetail()
        d.batch.id = 9; d.batch.project = "mason"; d.batch.tasks = [1, 2]
        d.batch.stateText = "running suites"; d.batch.severity = "ok"; d.batch.severityReason = "fine"
        var h = LandingPages.batchHeader(d)
        XCTAssertEqual(h.title, "Batch #9 · mason · 2 tasks")
        XCTAssertEqual(h.text, "running suites")
        XCTAssertNil(h.progress)
        XCTAssertEqual(h.eta, "")
        XCTAssertEqual(h.reason, "")
        h = LandingPages.batchHeader(Self.fullBatch())
        XCTAssertEqual(h.text, "Red in tests, finding the cause")
        XCTAssertEqual(h.progress, 0.4)
        XCTAssertEqual(h.eta, "lands ~07:25 if green")
        XCTAssertEqual(h.reason, "stuck: no runner")
    }
}
