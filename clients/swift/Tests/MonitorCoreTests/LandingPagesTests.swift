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
}
