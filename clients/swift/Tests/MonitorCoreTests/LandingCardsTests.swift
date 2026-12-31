// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest

@testable import MonitorCore

/// The Landing cards' ordering, idle set, widths and planned groups: pure, nothing rendered.
final class LandingCardsTests: XCTestCase {
    private func item(_ t: UInt64, batch: UInt64 = 0, position: UInt32 = 0) -> Mason_V1_TaskLanding {
        var i = Mason_V1_TaskLanding()
        i.task = t; i.key = "#\(t)"; i.title = "t\(t)"
        if batch > 0 { i.status = "in_batch"; i.batch = batch } else { i.status = "queued"; i.position = position }
        return i
    }

    private func card(_ name: String, landing: Int = 0, queued: Int = 0, debts: Int = 0) -> Mason_V1_ProjectLanding {
        var c = Mason_V1_ProjectLanding()
        c.project = name
        for n in 0..<landing { c.items.append(item(UInt64(100 + n), batch: 1)) }
        for n in 0..<queued { c.items.append(item(UInt64(200 + n), position: UInt32(n + 1))) }
        for n in 0..<debts { var d = Mason_V1_DebtLine(); d.id = UInt64(n + 1); c.debts.append(d) }
        return c
    }

    func testAnUpdateDrainShowsOnThePageAndOnTheHeldCard() {
        var v = Mason_V1_LandingView()
        XCTAssertNil(LandingCards.drainLine(v))
        v.drain = "masond update to f1eef2be is draining since 18:48"
        XCTAssertEqual(LandingCards.drainLine(v), v.drain)
        var c = Mason_V1_ProjectLanding(); c.project = "star"
        XCTAssertNil(LandingCards.drainHold(c))
        c.drainHold = "not forming: held for the masond update (since 18:48)"
        var f = Mason_V1_FreezeLine(); f.project = "star"; f.reason = "red"
        c.freezes = [f]
        XCTAssertEqual(LandingCards.drainHold(c), c.drainHold, "a freeze does not hide the drain")
    }

    func testTheRedAndConfirmingLinesAreSeparate() {
        var c = Mason_V1_ProjectLanding()
        XCTAssertNil(LandingCards.developRed(c))
        XCTAssertNil(LandingCards.developConfirming(c))
        c.developConfirming = "1 fixed test being confirmed on develop (#7 17/20)"
        XCTAssertNil(LandingCards.developRed(c))
        XCTAssertEqual(LandingCards.developConfirming(c), c.developConfirming)
        c.developRed = "develop red at 0123456789: 1 test (fix #9)"
        XCTAssertEqual(LandingCards.developRed(c), c.developRed)
    }

    /// The fixture of the exit test: a split batch, only queued tasks, an idle project.
    static func fixture() -> [Mason_V1_ProjectLanding] {
        var split = Mason_V1_ProjectLanding()
        split.project = "star"
        var b = Mason_V1_BatchLine()
        b.id = 7; b.project = "star"; b.running = true; b.tasks = [1, 2, 3, 4]; b.splitRound = 1
        b.landed = [1]; b.parked = [2]
        split.batches = [b]
        for t in [1, 2, 3, 4] as [UInt64] {
            var i = Mason_V1_TaskLanding(); i.task = t; i.status = "in_batch"; i.batch = 7; split.items.append(i)
        }
        var queued = Mason_V1_ProjectLanding(); queued.project = "mason"
        for t in [10, 11] as [UInt64] { var i = Mason_V1_TaskLanding(); i.task = t; i.status = "queued"; queued.items.append(i) }
        var idle = Mason_V1_ProjectLanding(); idle.project = "disk_free"
        return [idle, queued, split]
    }

    func testOrderIsMostContentFirstAndTiesByName() {
        let l = LandingCards.layout([card("b", queued: 2), card("a", landing: 1, queued: 1), card("c", debts: 3), card("d", queued: 1)])
        XCTAssertEqual(l.cards.map(\.project), ["a", "c", "b", "d"].sorted { x, y in
            let w = ["a": 2, "b": 2, "c": 3, "d": 1]
            return w[x]! != w[y]! ? w[x]! > w[y]! : x < y
        })
        XCTAssertEqual(l.cards.map(\.project), ["c", "a", "b", "d"])
    }

    func testWeightCountsLandingQueuedAndDebts() {
        XCTAssertEqual(LandingCards.weight(card("x", landing: 2, queued: 3, debts: 4)), 9)
    }

    func testIdleProjectsGoToWaitingByNameAndGetNoCard() {
        let l = LandingCards.layout([card("zed"), card("busy", queued: 1), card("amy")])
        XCTAssertEqual(l.cards.map(\.project), ["busy"])
        XCTAssertEqual(l.waiting, ["amy", "zed"])
    }

    func testFixtureOrderAndWaiting() {
        let l = LandingCards.layout(Self.fixture())
        XCTAssertEqual(l.cards.map(\.project), ["star", "mason"])
        XCTAssertEqual(l.waiting, ["disk_free"])
        let b = Self.fixture()[2].batches[0]
        XCTAssertEqual(LandingCards.splitBranches(b).map(\.kind), ["landed", "parked", "verifying"])
        XCTAssertEqual(LandingCards.splitBranches(b).last?.tasks, [3, 4])
    }

    func testPromotingBatchListsItsTasksAsPushing() {
        var b = Mason_V1_BatchLine(); b.tasks = [1, 2, 3]; b.landed = [1]; b.phase = "promoting"; b.splitRound = 2
        let branches = LandingCards.splitBranches(b)
        XCTAssertEqual(branches.map(\.kind), ["landed", "pushing"])
        XCTAssertEqual(branches.last?.label, "Pushing")
    }

    func testHeldBackMemberIsNotStillVerifying() {
        var b = Mason_V1_BatchLine(); b.tasks = [1, 2, 3]; b.heldBack = [1]; b.phase = "verifying"; b.splitRound = 1
        let branches = LandingCards.splitBranches(b)
        XCTAssertEqual(branches.map(\.kind), ["held", "verifying"])
        XCTAssertEqual(branches.last?.tasks, [2, 3])
    }

    func testFirstRoundBatchWithNothingHeldHasNoBranches() {
        var b = Mason_V1_BatchLine(); b.tasks = [1, 2]; b.phase = "verifying"; b.splitRound = 1
        XCTAssertTrue(LandingCards.splitBranches(b).isEmpty)
    }

    func testUnsplitBatchHasNoBranches() {
        var b = Mason_V1_BatchLine(); b.tasks = [1, 2]
        XCTAssertTrue(LandingCards.splitBranches(b).isEmpty)
    }

    func testWidthClampsAndPersists() {
        XCTAssertEqual(LandingCards.clampWidth(10), LandingCards.minWidth)
        XCTAssertEqual(LandingCards.clampWidth(99_999), LandingCards.maxWidth)
        XCTAssertEqual(LandingCards.clampWidth(.nan), LandingCards.initialWidth)
        XCTAssertGreaterThan(LandingCards.initialWidth, 300)
        let p = MemoryPreferences()
        XCTAssertEqual(LandingCards.width("a", p), LandingCards.initialWidth)
        LandingCards.setWidth(500, for: "a", p)
        XCTAssertEqual(LandingCards.width("a", p), 500)
        XCTAssertEqual(LandingCards.width("b", p), LandingCards.initialWidth, "kept per project")
        p.setDouble(1, for: "landingCard.width:a")
        XCTAssertEqual(LandingCards.width("a", p), LandingCards.minWidth, "a stored value is clamped on read")
    }

    func testPlannedGroupsHeadedAndOrdered() {
        var c = card("p", queued: 3)
        func g(_ o: UInt32, _ tasks: [UInt64], _ text: String, starts: String = "") -> Mason_V1_PlannedGroup {
            var x = Mason_V1_PlannedGroup(); x.ordinal = o; x.tasks = tasks; x.endsText = text; x.starts = starts; return x
        }
        c.planned = [g(2, [202], "end of the queue"), g(1, [200, 201], "full at 2 tasks", starts: "now")]
        let r = LandingCards.plannedGroups(c)
        XCTAssertEqual(r.map(\.heading), ["Next batch", "Then"])
        XCTAssertEqual(r.map(\.size), ["2 tasks", "1 task"])
        XCTAssertEqual(r[0].why, "full at 2 tasks")
        XCTAssertEqual(r[0].starts, "now")
        XCTAssertEqual(r[1].starts, "")
        XCTAssertTrue(LandingCards.unplanned(c).isEmpty)
        c.planned = [g(1, [200], "x")]
        XCTAssertEqual(LandingCards.unplanned(c).map(\.task), [201, 202])
    }

    func testTheBatchFinishAndEachGroupsLandingTimeAreShown() {
        var b = Mason_V1_BatchLine()
        XCTAssertEqual(LandingCardText.etaText(b), "", "an older daemon sends none")
        b.etaText = "lands ~07:25 if green, +~40 min per red round"
        XCTAssertEqual(LandingCardText.etaText(b), "lands ~07:25 if green, +~40 min per red round")
        XCTAssertEqual(LandingCardText.etaText(nil), "")
        var c = card("p", queued: 1)
        var g = Mason_V1_PlannedGroup(); g.ordinal = 1; g.tasks = [200]; g.endsText = "full at 1 tasks"; g.landsText = "lands ~09:10"
        c.planned = [g]
        XCTAssertEqual(LandingCards.plannedGroups(c)[0].why, "full at 1 tasks · lands ~09:10")
    }

    func testTwoPlannedCardsAndACountOfTheRest() {
        func group(_ o: UInt32, _ tasks: [UInt64]) -> Mason_V1_PlannedGroup {
            var g = Mason_V1_PlannedGroup(); g.ordinal = o; g.tasks = tasks; g.endsText = "end \(o)"; return g
        }
        // No groups (an older daemon, or the plan lagging the queue): only the count.
        var none = card("p", landing: 2, queued: 3)
        XCTAssertEqual(LandingCards.waitingSummary(none), .init(planned: [], more: "3 tasks waiting"))
        none = card("p", queued: 1)
        XCTAssertEqual(LandingCards.waitingSummary(none).more, "1 task waiting")
        XCTAssertEqual(LandingCards.waitingSummary(card("p", landing: 2)), .init(planned: [], more: nil))

        var one = card("p", queued: 2)
        one.planned = [group(1, [200, 201])]
        var w = LandingCards.waitingSummary(one)
        XCTAssertEqual(w.planned.map { [$0.heading, $0.tasks, $0.line] }, [["Next batch", "2 tasks", "end 1"]])
        XCTAssertNil(w.more)

        var two = card("p", queued: 4)
        var first = group(1, [200]), second = group(2, [201, 202])
        first.starts = "now"; first.landsText = "lands ~09:10"; second.landsText = "lands ~10:00"
        two.planned = [second, first]
        w = LandingCards.waitingSummary(two)
        XCTAssertEqual(w.planned.map(\.heading), ["Next batch", "Then"])
        XCTAssertEqual(w.planned.map(\.line), ["Starts: now", "lands ~10:00"])
        XCTAssertEqual(w.more, "+1 more task waiting", "the unplanned task")

        var five = card("p", queued: 8)
        five.planned = (1...5).map { group(UInt32($0), [UInt64(199 + $0)]) }
        w = LandingCards.waitingSummary(five)
        XCTAssertEqual(w.planned.map(\.ordinal), [1, 2])
        XCTAssertEqual(w.more, "+6 more tasks waiting", "three later groups and three unplanned tasks")
    }

    func testTheCardShowsASettingsErrorButNotTheSettings() {
        var c = card("p", queued: 1)
        c.mode = "batches of 8, window 10 min"
        XCTAssertTrue(LandingCards.problems(c).isEmpty, "the settings are not on the card")
        XCTAssertEqual(LandingCards.settingsText(c), c.mode, "the queue page says them")
        c.modeError = "p (.mason/landing.toml): unknown mode"
        let p = LandingCards.problems(c)
        XCTAssertEqual(p.map(\.line), ["Landing settings: p (.mason/landing.toml): unknown mode"])
        XCTAssertEqual(p.map(\.kind), [.settings])
        XCTAssertEqual(p.map(\.attention), [true])
        c.mode = "default"
        XCTAssertNil(LandingCards.settingsText(c))
        c.mode = ""
        XCTAssertNil(LandingCards.settingsText(c))
    }

    func testAProjectsProblemsAreOneLineEachWithTheFullTextKept() {
        var f = Mason_V1_FreezeLine()
        f.project = "star"; f.reason = "static red"; f.fixNote = "fix task #7 is running"
        f.lifting = "lifting: CI running on abc1234"
        var c = Mason_V1_ProjectLanding()
        c.project = "star"
        XCTAssertTrue(LandingCards.problems(c).isEmpty)
        c.drainHold = "not forming: held for the masond update"
        c.developRed = "develop red at 0123456789: 2 tests (fix #7, #9)"
        c.developConfirming = "1 fixed test being confirmed on develop (#4 17/20)"
        c.freezes = [f]
        c.holds = ["frozen: static red", "", "paused (drain pause by owner)"]
        let p = LandingCards.problems(c)
        XCTAssertEqual(p.map(\.kind), [.drain, .developRed, .developConfirming, .freeze, .hold],
                       "the hold that repeats the freeze is left out")
        XCTAssertEqual(Set(p.map(\.id)).count, p.count)
        XCTAssertEqual(p.map(\.attention), [true, true, false, true, true])
        XCTAssertEqual(p[1].full, c.developRed)
        XCTAssertEqual(p[3].full, "Frozen: static red\nfix task #7 is running\nlifting: CI running on abc1234")
        XCTAssertEqual(p[3].line, "Frozen: static red · fix task #7 is running · lifting: CI running on abc1234")
        XCTAssertEqual(p[4].line, "Held: paused (drain pause by owner)")
        XCTAssertNil(LandingCards.debtsLink(c))
        XCTAssertEqual(LandingCards.debtsLink(card("p", debts: 1)), "1 debt")
        XCTAssertEqual(LandingCards.debtsLink(card("p", debts: 3)), "3 debts")
    }

    /// #4842: flaky tests are their own line, between the red and the confirming one, and a warning.
    func testAFlakyLineIsAWarningBetweenRedAndConfirming() {
        var c = card("star", queued: 1)
        c.developRed = "develop red at 0123456789: 1 test (fix #9)"
        c.developConfirming = "1 fixed test being confirmed on develop (#4 17/20)"
        c.developFlaky = .with {
            $0.line = "2 flaky tests being fixed on develop (#7)"
            $0.tests = [.with { $0.suite = "s"; $0.test = "a" }, .with { $0.suite = "s"; $0.test = "b" }]
        }
        let p = LandingCards.problems(c)
        XCTAssertEqual(p.map(\.kind), [.developRed, .developFlaky, .developConfirming])
        XCTAssertEqual(p.map(\.attention), [true, false, false])
        XCTAssertEqual(p.map(\.warning), [false, true, false])
        XCTAssertEqual(p[1].full, c.developFlaky.line)
        XCTAssertEqual(p[1].tests.map(\.test), ["a", "b"])
        c.developFlaky = .init()
        XCTAssertEqual(LandingCards.problems(c).map(\.kind), [.developRed, .developConfirming], "no line, nothing drawn")
        c.clearDevelopFlaky()
        XCTAssertNil(LandingCards.developFlaky(c))
    }

    func testIdleProjectsAreOneLine() {
        let l = LandingCards.layout([card("djukebox"), card("busy", queued: 1), card("disk_free")])
        XCTAssertEqual(LandingCards.idleLine(l.waiting), "Idle: disk_free, djukebox")
        XCTAssertNil(LandingCards.idleLine(LandingCards.layout([card("busy", queued: 1)]).waiting))
    }

    func testStubRoutesRoundTripThroughUrls() {
        for p in [Page.landingBatch(5), .landingHistory("star"), .landingDebts("disk_free"), .landingQueue("star")] {
            XCTAssertEqual(Page.from(url: p.url), p)
        }
    }

    func testAFreezeCardShowsTheFixTaskLineTheRunAndEveryHold() {
        var f = Mason_V1_FreezeLine()
        f.project = "star"; f.fixTask = 2045; f.fixNeedsApproval = true
        f.fixNote = "fix task #2045 is waiting for your approval"
        f.lifting = "lifting: CI running on abc1234"
        f.runURL = "https://example.test/runs/1"
        XCTAssertEqual(LandingCards.freezeLines(f), [
            "fix task #2045 is waiting for your approval",
            "lifting: CI running on abc1234",
            "failing run: https://example.test/runs/1",
        ])
        XCTAssertTrue(LandingCards.canApproveFix(f))
        f.fixNeedsApproval = false
        XCTAssertFalse(LandingCards.canApproveFix(f))
        var c = Mason_V1_ProjectLanding()
        c.project = "star"; c.freezes = [f]
        c.holds = ["frozen: static red", "held for the takeover (no time)"]
        XCTAssertEqual(LandingCards.holdLines(c).count, 2)
        XCTAssertFalse(LandingCards.isIdle(c), "a freeze keeps its card")
    }

    @MainActor
    func testCloseWindowShownOnlyForTheFirstWindowGroupOnOwnerDevices() {
        func group(_ n: UInt32, can: Bool) -> Mason_V1_PlannedGroup {
            var g = Mason_V1_PlannedGroup()
            g.ordinal = n; g.tasks = [UInt64(n)]; g.canCloseWindow = can
            return g
        }
        var c = Mason_V1_ProjectLanding()
        c.project = "mason"
        c.planned = [group(1, can: true), group(2, can: false)]
        let rows = LandingCards.plannedGroups(c)
        let m = MonitorModel()
        m.connected = true
        m.isOwner = true
        XCTAssertEqual(rows.map { m.canCloseWindow($0) }, [true, false])
        m.isOwner = false
        XCTAssertFalse(m.canCloseWindow(rows[0]), "only a device that can act offers it")
        // The confirm says the tests still run, and the command is about the project.
        XCTAssertTrue(CloseWindowAsk(project: "mason", tasks: 3).confirmText.contains("these 3 tasks"))
        XCTAssertTrue(CloseWindowAsk(project: "mason", tasks: 3).confirmText.contains("with their tests"))
        var cmd = Mason_V1_Command()
        cmd.closeWindow = .with { $0.project = "mason" }
        XCTAssertEqual(PendingCommand.describeNamed(cmd)?.key, "close_window:mason")
    }

    // MARK: #4282 batch cards

    private func line(_ id: UInt64, _ text: String = "", running: Bool = true) -> Mason_V1_BatchLine {
        var b = Mason_V1_BatchLine(); b.id = id; b.running = running; b.cardText = text
        return b
    }

    func testBatchCardsKeepTheDaemonsOrderAndSortByIdWithoutIt() {
        let daemon = [line(9, "Pushing"), line(3, "Running tests"), line(5, "Done", running: false)]
        XCTAssertEqual(LandingCards.runningBatches(daemon).map(\.id), [9, 3])
        // One line is enough: the daemon that sent it ordered them.
        XCTAssertEqual(LandingCards.runningBatches([line(9), line(3, "Running tests")]).map(\.id), [9, 3])
        XCTAssertEqual(LandingCards.runningBatches([line(9), line(3), line(5)]).map(\.id), [3, 5, 9])
    }

    func testABatchCardSaysNumberTasksAndOneLine() {
        var b = line(7, "Running tests")
        b.tasks = [1, 2]; b.phase = "verifying"; b.phaseWords = "running suites"; b.stateText = "running suites: cargo"
        b.severity = "ok"; b.severityReason = "not shown"
        var c = LandingCards.batchCard(b)
        XCTAssertEqual([c.title, c.tasks, c.line, c.reason], ["Batch #7", "2 tasks", "Running tests", ""])
        XCTAssertNil(c.progress, "no bar when the daemon sends no figure")
        XCTAssertEqual(c.hover(open: "Double-click to open"), "Running tests\nDouble-click to open")

        b.cardProgress = 1.5; b.severity = "stuck"; b.severityReason = "no runner"
        c = LandingCards.batchCard(b)
        XCTAssertEqual(c.progress, 1)
        XCTAssertEqual(c.hover(), "Running tests\nno runner")

        // An older daemon: the phase in words, then the state, then the phase.
        b.cardText = ""
        XCTAssertEqual(LandingCards.batchCard(b).line, "running suites")
        b.phaseWords = ""
        XCTAssertEqual(LandingCards.batchCard(b).line, "running suites: cargo")
        b.stateText = ""
        XCTAssertEqual(LandingCards.batchCard(b).line, "verifying")
    }

    // MARK: #2959 badges

    func testPlannedGroupBadges() {
        var c = card("p", queued: 3)
        var a = Mason_V1_PlannedGroup(); a.ordinal = 1; a.tasks = [200]; a.endsText = "x"
        var b = Mason_V1_PlannedGroup(); b.ordinal = 2; b.tasks = [201, 202]; b.endsText = "end"
        b.lane = "clients"; b.priority = "high"; b.rankText = "lands 2nd · high priority"
        b.starts = "after batch #1616 lands"
        var k = Mason_V1_KeptApart(); k.task = 201; k.text = "#201: predicted conflict with #2769 (batch #1616)"
        b.keptApart = [k]
        b.waitsOn = .with { $0.text = "1 of 1 Rust batch running" }
        c.planned = [a, b]
        let r = LandingCards.plannedGroups(c)
        XCTAssertEqual(r[1].rank, "2nd")
        XCTAssertEqual(r[1].priority, "high")
        XCTAssertTrue(r[1].clientOnly)
        XCTAssertEqual(r[1].rankText, "lands 2nd · high priority")
        XCTAssertEqual(r[1].keptApart, ["#201: predicted conflict with #2769 (batch #1616)"])
        XCTAssertEqual(r[1].waitsOn, "1 of 1 Rust batch running")
        XCTAssertEqual(r[1].starts, "after batch #1616 lands", "a later group keeps its starts")
        XCTAssertFalse(r[0].clientOnly)
        XCTAssertEqual(LandingCards.ordinalWord(11), "11th")
        XCTAssertEqual(LandingCards.ordinalWord(3), "3rd")
    }

    func testRunningBatchKeepsOutLine() {
        var b = Mason_V1_BatchLine()
        b.lane = "clients"; b.priority = "urgent"; b.rankText = "running 1st of 2 · urgent priority"
        var k = Mason_V1_KeptApart(); k.text = "#2420: predicted conflict with #2769"
        b.keptApart = [k]
        let x = LandingCards.batchBadges(b)
        XCTAssertEqual(x.keepsOut, ["#2420: predicted conflict with #2769"])
        XCTAssertEqual(x.priority, "urgent")
        XCTAssertTrue(x.clientOnly)
        XCTAssertFalse(x.isEmpty)
    }

    func testOlderDaemonShowsNoBadges() {
        XCTAssertTrue(LandingCards.batchBadges(Mason_V1_BatchLine()).isEmpty)
        var c = card("p", queued: 1)
        var g = Mason_V1_PlannedGroup(); g.ordinal = 1; g.tasks = [200]
        c.planned = [g]
        let r = LandingCards.plannedGroups(c)[0]
        XCTAssertEqual(r.priority, "")
        XCTAssertFalse(r.clientOnly)
        XCTAssertTrue(r.keptApart.isEmpty)
        XCTAssertEqual(r.waitsOn, "")
        XCTAssertEqual(r.rankText, "")
    }
}
