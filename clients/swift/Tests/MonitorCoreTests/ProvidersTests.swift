// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import Observation
import XCTest

@testable import MonitorCore

/// The Providers screen's view model: card states, price categories, ordering, waits and the add form.
final class ProvidersTests: XCTestCase {
    private func status(_ name: String, billing: String = "subscription", overage: String = "hold",
                        availability: String = "accepting", priority: Int64? = nil) -> Mason_V1_ProviderStatus {
        var p = Mason_V1_ProviderStatus()
        p.name = name; p.adapterName = "claude"; p.model = "opus"; p.billing = billing; p.overage = overage
        p.availability = availability; p.tier = "strong"; p.speedTps = 60
        p.sessionsUsed = 1; p.sessionsLimit = 3
        if let priority { p.hasPriority_p = true; p.priority = priority }
        return p
    }

    private let utc = TimeZone(identifier: "UTC")!

    func testPriceCategories() {
        XCTAssertEqual(ProviderCard.category(billing: "free", overage: "hold"), "free")
        XCTAssertEqual(ProviderCard.category(billing: "subscription", overage: "hold"), "subscription")
        XCTAssertEqual(ProviderCard.category(billing: "subscription", overage: "allow"), "subscription with overage")
        XCTAssertEqual(ProviderCard.category(billing: "credits", overage: "hold"), "credits")
        XCTAssertEqual(ProviderCard.category(billing: "api", overage: "hold"), "paid")
    }

    func testAvailabilityStates() {
        var p = status("a")
        XCTAssertEqual(ProviderCard(p, timeZone: utc).availabilityText, "can take a session now")
        p.availability = "paused"
        let c = ProviderCard(p, timeZone: utc)
        XCTAssertTrue(c.paused)
        XCTAssertEqual(c.availabilityText, "paused")
        p.availability = "not_logged_in"
        XCTAssertEqual(ProviderCard(p, timeZone: utc).availabilityText, "not logged in")
        p.availability = "down"; p.availabilityReason = "no answer"
        XCTAssertEqual(ProviderCard(p, timeZone: utc).availabilityText, "down (no answer)")
        p.availability = "waiting"
        XCTAssertEqual(ProviderCard(p, timeZone: utc).availabilityText, "waiting, end time unknown (no answer)")
        p.availabilityReason = ""; p.hasAvailableUntil_p = true; p.availableUntilMs = 1_800_000_000_000
        XCTAssertTrue(ProviderCard(p, timeZone: utc).availabilityText.hasPrefix("waiting until "))
    }

    // Task 4594: the pacing and moved-sessions words are the daemon's.
    func testPacingAndMovedWords() {
        var p = status("a")
        p.paced = true
        p.pacingText = "Pacing: usage window will not last"
        p.movedText = "Claude is out until 21:10; 9 sessions moved to Codex"
        let c = ProviderCard(p, timeZone: utc)
        XCTAssertEqual(c.availabilityText, "Pacing: usage window will not last")
        XCTAssertTrue(c.paced)
        XCTAssertEqual(c.movedText, "Claude is out until 21:10; 9 sessions moved to Codex")
        // Set aside: still accepting, with the daemon's sentence.
        p.paced = false
        p.pacingText = "Climbing fast; used because the other accounts are out"
        XCTAssertEqual(ProviderCard(p, timeZone: utc).availabilityText, p.pacingText)
        XCTAssertFalse(ProviderCard(p, timeZone: utc).paced)
        // A held account says its hold, not the pacing.
        p.availability = "paused"
        XCTAssertEqual(ProviderCard(p, timeZone: utc).availabilityText, "paused")
    }

    func testCostingExtraAndAdapterModel() {
        var p = status("a", billing: "subscription", overage: "allow")
        p.costsExtraNow = true
        let c = ProviderCard(p, timeZone: utc)
        XCTAssertTrue(c.costsExtra)
        XCTAssertEqual(c.adapterModel, "claude · opus")
        XCTAssertEqual(c.tierSpeed, "strong, 60 tok/s (as given)")
        XCTAssertEqual(c.sessions, "1 of 3 sessions")
        XCTAssertEqual(c.measured, "")
    }

    func testCardsFollowPriorityWithUnsetLast() {
        let cards = ProviderCards.ordered([status("c"), status("b", priority: 2), status("a", priority: 1)], timeZone: utc)
        XCTAssertEqual(cards.map(\.name), ["a", "b", "c"])
    }

    func testMove() {
        XCTAssertEqual(ProviderCards.move(["a", "b", "c"], from: 2, to: 0), ["c", "a", "b"])
        XCTAssertEqual(ProviderCards.move(["a", "b", "c"], from: 0, to: 2), ["b", "c", "a"])
        XCTAssertEqual(ProviderCards.move(["a", "b"], from: 1, to: 1), ["a", "b"])
        XCTAssertEqual(ProviderCards.move(["a", "b"], from: 5, to: 0), ["a", "b"])
    }

    func testWaitsAndMoveOffer() {
        var r = Mason_V1_TaskRow()
        r.id = 7; r.title = "Fix"; r.whyWaiting = "waiting for claude limit, expected about Tue 09:00 UTC (in 2 h)"
        var other = Mason_V1_TaskRow()
        other.id = 8; other.whyWaiting = "Waiting for compile slot"
        let w = ProviderCards.waits([r, other])
        XCTAssertEqual(w.map(\.task), [7])
        XCTAssertEqual(w.first?.account, "claude")
        let cards = ProviderCards.ordered([status("claude", availability: "waiting"), status("codex", availability: "paused")], timeZone: utc)
        XCTAssertFalse(ProviderCards.anyAccepting(cards, except: "claude"))
        let more = ProviderCards.ordered([status("claude", availability: "waiting"), status("codex")], timeZone: utc)
        XCTAssertTrue(ProviderCards.anyAccepting(more, except: "claude"))
    }

    func testMoveButtonFollowsTheRowsOffer() {
        var r = Mason_V1_TaskRow()
        r.id = 7; r.title = "Fix"; r.whyWaiting = "waiting for codex limit, time unknown"
        r.moveOffered = "claude"
        var w = ProviderCards.waits([r])
        XCTAssertTrue(w[0].canMove)
        XCTAssertEqual(w[0].moveLabel, "Move to claude")
        r.moveOffered = ""; r.moveRefusal = "no other account is accepting a session now (claude: the project is pinned to codex)"
        w = ProviderCards.waits([r])
        XCTAssertFalse(w[0].canMove)
        XCTAssertEqual(w[0].moveLabel, "Move to another provider")
        XCTAssertEqual(w[0].refusal, r.moveRefusal)
    }

    func testAddFormBodyAndChoices() throws {
        let json = #"{"adapters":[{"name":"claude","install":"npm i","login":"claude login","login_note":"n","billing":["subscription","api"],"env_file":""}]}"#
        var f = AddProviderForm()
        f.adapters = AdapterInfo.list(json: json)
        XCTAssertFalse(f.canSubmit)
        f.choose(adapter: "claude")
        XCTAssertEqual(f.billing, "subscription")
        f.name = " work "
        XCTAssertTrue(f.canSubmit)
        f.billing = "api"; f.monthlyBudget = "50"
        let o = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(f.body().utf8)) as? [String: Any])
        XCTAssertEqual(o["name"] as? String, "work")
        XCTAssertEqual(o["billing"] as? String, "api")
        XCTAssertEqual(o["monthly_budget_usd"] as? Double, 50)
    }

    func testTestResult() {
        let t = ProviderTestResult(json: #"{"test":{"state":"running","lines":["a"]}}"#)
        XCTAssertEqual(t?.running, true)
        XCTAssertEqual(t?.lines, ["a"])
        XCTAssertNil(ProviderTestResult(json: "{}"))
    }

    // Task 2180: the card's lines for the tasks the account is serving.
    func testCardServingLines() {
        var p = status("claude")
        var run = Mason_V1_ProviderTask()
        run.task = 12; run.project = "mason"; run.step = "develop"; run.model = "sonnet"
        run.sinceMs = 1_000_000
        var wait = Mason_V1_ProviderTask()
        wait.task = 15; wait.project = "star"; wait.step = "explore"; wait.waiting = true
        wait.sinceMs = 1_000_000 + 240_000
        p.serving = [run, wait]
        let c = ProviderCard(p, timeZone: utc, now: 1_000_000 + 360_000)
        XCTAssertEqual(c.serving.map(\.text), ["#12 develop · mason · sonnet · 6 min", "#15 explore · star · 2 min · waiting at the gate"])
        XCTAssertEqual(c.serving.map(\.waiting), [false, true])
        XCTAssertEqual(c.serving.map(\.task), [12, 15])
        XCTAssertEqual(ProviderCards.ordered([p], timeZone: utc, now: 1_360_000).first?.serving.count, 2)
        XCTAssertTrue(ProviderCard(status("idle"), timeZone: utc).serving.isEmpty)
    }

    // Task 2180: a row names its account only with two or more accounts.
    func testRowAccountLabelRule() {
        var r = Mason_V1_TaskRow()
        r.account = "claude_api_key"
        XCTAssertNil(ProviderCards.accountLabel(r, accounts: 1))
        XCTAssertNil(ProviderCards.accountLabel(r, accounts: 0))
        XCTAssertEqual(ProviderCards.accountLabel(r, accounts: 2), "claude_api_key")
        r.account = ""
        XCTAssertNil(ProviderCards.accountLabel(r, accounts: 2))
    }

    func testOtherPolicySwitchesBetweenSpeedAndFiscalRestraint() {
        XCTAssertEqual(ProviderCards.otherPolicy("speed"), "fiscal-restraint")
        XCTAssertEqual(ProviderCards.otherPolicy("fiscal-restraint"), "speed")
        XCTAssertEqual(ProviderCards.otherPolicy("spending"), "speed")
    }

    // Task 2190: the drag status label is a function of (from, to).
    func testDragLabel() {
        XCTAssertEqual(ProviderCards.dragLabel(from: 2, to: 0), "Top priority")
        XCTAssertEqual(ProviderCards.dragLabel(from: 0, to: 2), "Reduce priority")
        XCTAssertEqual(ProviderCards.dragLabel(from: 3, to: 1), "Increase priority")
        XCTAssertEqual(ProviderCards.dragLabel(from: 1, to: 2), "Reduce priority")
        XCTAssertNil(ProviderCards.dragLabel(from: 1, to: 1))
        XCTAssertNil(ProviderCards.dragLabel(from: -1, to: 0))
    }

    // Task 2259: two rows of 100x100 cards, 20 apart: 0 1 2 on top, 3 4 below.
    private let grid: [CGRect] = [
        CGRect(x: 0, y: 0, width: 100, height: 100), CGRect(x: 120, y: 0, width: 100, height: 100),
        CGRect(x: 240, y: 0, width: 100, height: 100),
        CGRect(x: 0, y: 120, width: 100, height: 100), CGRect(x: 120, y: 120, width: 100, height: 100),
    ]

    func testDropIndexSameRowLeftAndRight() {
        XCTAssertEqual(ProviderCards.dropIndex(frames: grid, point: CGPoint(x: 250, y: 50), from: 1), 2)
        XCTAssertEqual(ProviderCards.dropIndex(frames: grid, point: CGPoint(x: 10, y: 50), from: 1), 0)
        XCTAssertEqual(ProviderCards.dropIndex(frames: grid, point: CGPoint(x: 150, y: 50), from: 1), 1)
    }

    func testDropIndexNextRow() {
        XCTAssertEqual(ProviderCards.dropIndex(frames: grid, point: CGPoint(x: 50, y: 150), from: 1), 3)
        XCTAssertEqual(ProviderCards.dropIndex(frames: grid, point: CGPoint(x: 150, y: 210), from: 0), 4)
        // In the gap between rows, nearer the lower one.
        XCTAssertEqual(ProviderCards.dropIndex(frames: grid, point: CGPoint(x: 50, y: 115), from: 2), 3)
    }

    func testDropIndexBeforeFirstAndPastLast() {
        XCTAssertEqual(ProviderCards.dropIndex(frames: grid, point: CGPoint(x: 0, y: 0), from: 3), 0)
        // Right of the last card, in the empty end of the second row: the nearest slot is the last.
        XCTAssertEqual(ProviderCards.dropIndex(frames: grid, point: CGPoint(x: 240, y: 210), from: 0), 4)
        // A one-column list: the gap between two cards resolves to the nearer one.
        let list = [CGRect(x: 0, y: 0, width: 300, height: 80), CGRect(x: 0, y: 100, width: 300, height: 200)]
        XCTAssertEqual(ProviderCards.dropIndex(frames: list, point: CGPoint(x: 150, y: 95), from: 0), 1)
        XCTAssertEqual(ProviderCards.dropIndex(frames: list, point: CGPoint(x: 150, y: 299), from: 0), 1)
    }

    func testDropIndexOutsideStaysAtFrom() {
        XCTAssertEqual(ProviderCards.dropIndex(frames: grid, point: CGPoint(x: 500, y: 50), from: 1), 1)
        XCTAssertEqual(ProviderCards.dropIndex(frames: grid, point: CGPoint(x: 50, y: -10), from: 2), 2)
        XCTAssertEqual(ProviderCards.dropIndex(frames: grid, point: CGPoint(x: 50, y: 400), from: 4), 4)
        XCTAssertEqual(ProviderCards.dropIndex(frames: [], point: CGPoint(x: 1, y: 1), from: 3), 3)
    }

    func testStripState() {
        // Not moved yet: green with no text above the dragged card's own slot, plain elsewhere.
        for i in 0..<4 {
            let s = ProviderCards.stripState(index: i, from: 2, to: 2)
            XCTAssertEqual(s.highlighted, i == 2)
            XCTAssertNil(s.text)
        }
        XCTAssertTrue(ProviderCards.stripState(index: 0, from: 2, to: 0).highlighted)
        XCTAssertEqual(ProviderCards.stripState(index: 0, from: 2, to: 0).text, "Top priority")
        XCTAssertEqual(ProviderCards.stripState(index: 1, from: 3, to: 1).text, "Increase priority")
        XCTAssertEqual(ProviderCards.stripState(index: 3, from: 1, to: 3).text, "Reduce priority")
        XCTAssertTrue(ProviderCards.stripState(index: 3, from: 1, to: 3).highlighted)
        for (from, to) in [(2, 0), (3, 1), (1, 3)] {
            for i in 0..<5 where i != to {
                let s = ProviderCards.stripState(index: i, from: from, to: to)
                XCTAssertFalse(s.highlighted, "\(from)->\(to) strip \(i)")
                XCTAssertNil(s.text)
            }
        }
    }

    func testRankLabels() {
        XCTAssertEqual((0..<4).map { ProviderCards.rankLabel($0) }, ["Preferred provider", "2nd", "3rd", "4th"])
        XCTAssertEqual(ProviderCards.rankLabel(10), "11th")
        XCTAssertEqual(ProviderCards.rankLabel(20), "21st")
        XCTAssertEqual(ProviderCards.rankLabel(11), "12th")
    }

    func testPolicyNamesAndHelp() {
        XCTAssertEqual(ProviderCards.policyName("speed"), "Speed")
        XCTAssertEqual(ProviderCards.policyName("fiscal-restraint"), "Fiscal restraint")
        XCTAssertEqual(ProviderCards.policyName("spending"), "Fiscal restraint")
        XCTAssertTrue(ProviderCards.policyHelp("speed").contains("every account"))
        XCTAssertTrue(ProviderCards.policyHelp("spending").contains("never starts a session that costs extra"))
    }

    func testCardLabelAndLevel() {
        var p = status("idle")
        XCTAssertEqual(ProviderCard(p, timeZone: utc).label, p.name)
        XCTAssertEqual(ProviderCard(p, timeZone: utc).level, .unknown)
        p.label = "Work Claude"; p.level = "extra"; p.levelText = "Costing extra."
        let c = ProviderCard(p, timeZone: utc)
        XCTAssertEqual(c.label, "Work Claude")
        XCTAssertEqual(c.level, .extra)
        XCTAssertEqual(c.level.tone, .caution)
        XCTAssertEqual(ProviderLevel.notLoggedIn.tone, .error)
    }

    func testWindowZoneTones() {
        var a = Mason_V1_UsageWindow(); a.id = "5h"; a.zone = "ok"
        var b = Mason_V1_UsageWindow(); b.id = "wk"; b.zone = "low"
        var c = Mason_V1_UsageWindow(); c.id = "x"; c.zone = "blocked"
        var d = Mason_V1_UsageWindow(); d.id = "y"; d.zone = "sideways"
        var p = status("idle")
        p.windows = [a, b, c, d]
        let w = ProviderCard(p, timeZone: utc).usage.windows
        XCTAssertEqual(w.map(\.tone), [.ok, .caution, .error, .neutral])
    }

    func testUsageSubscriptionWithAndWithoutPercent() {
        var p = status("idle")
        var w = Mason_V1_UsageWindow()
        w.id = "5h"; w.label = "5-hour"; w.reported = true; w.hasPercent_p = true; w.percent = 82
        w.hasReset_p = true; w.resetsText = "legacy reset description"; w.runsOutText = "at this rate: limit in ~2 h"
        var n = Mason_V1_UsageWindow()
        n.id = "wk"; n.label = "weekly"; n.reported = true
        var u = Mason_V1_UsageWindow()
        u.id = "x"; u.label = "other"
        p.windows = [w, n, u]
        p.hasSnapshot_p = true; p.age = "as of 2 min ago"
        var l = Mason_V1_TokenLine()
        l.hasInput_p = true; l.input = 1000; l.hasOutput_p = true; l.output = 500
        p.tokensWindow.byModel = [l]
        let us = ProviderCard(p, timeZone: utc).usage
        XCTAssertEqual(us.windows[0].text, "82% used · 18% left")
        XCTAssertEqual(us.windows[0].percent, 82)
        XCTAssertEqual(us.windows[0].reset, w.resetsText)
        XCTAssertEqual(us.windows[0].runsOut, "at this rate: limit in ~2 h")
        XCTAssertEqual(us.windows[1].text, "no percentage reported")
        XCTAssertNil(us.windows[1].percent)
        XCTAssertEqual(us.windows[2].text, "not reported yet")
        XCTAssertEqual(us.tokensWindow, "tokens this window: 1.5k")
        XCTAssertEqual(us.tokensWeek, "")
        XCTAssertEqual(us.age, "as of 2 min ago")
        XCTAssertEqual(ProviderCard(status("idle"), timeZone: utc).usage.age, "nothing reported yet")
    }

    func testUsageResetUsesDeviceTime() {
        let zone = TimeZone(identifier: "America/Los_Angeles")!
        let now: UInt64 = 1_796_658_360 // Mon 07:46 in Los Angeles
        let window = Mason_V1_UsageWindow.with {
            $0.reported = true
            $0.hasReset_p = true
            $0.resetsAt = 1_796_666_400
            $0.resetsText = "legacy reset description"
        }
        var p = status("idle")
        p.windows = [window]
        XCTAssertEqual(ProviderCard(p, timeZone: zone, now: now * 1000).usage.windows[0].reset,
                       "resets in 2 h 14 m, at 10:00")
        XCTAssertEqual(ProviderUsage.resetText(window, now: now, timeZone: zone), "resets in 2 h 14 m, at 10:00")

        var later = window
        later.resetsAt = 1_796_718_600 // Tue 00:30 in Los Angeles
        let evening: UInt64 = 1_796_713_200 // Mon 23:00 in Los Angeles, Tue in UTC
        XCTAssertEqual(ProviderUsage.resetText(later, now: evening, timeZone: zone), "resets in 1 h 30 m, at Tue 00:30")
        XCTAssertEqual(ProviderUsage.resetText(later, now: later.resetsAt, timeZone: zone), "reset time has passed")

        later.resetsAt = 0
        XCTAssertEqual(ProviderUsage.resetText(later, now: now, timeZone: zone), window.resetsText)
        later.hasReset_p = false
        XCTAssertNil(ProviderUsage.resetText(later, now: now, timeZone: zone))
    }

    func testUsageCreditsAndApi() {
        var p = status("idle")
        p.spend.hasCreditLeft_p = true; p.spend.creditLeftUsd = 12.4
        p.spend.cycleResetsAt = 1_765_756_800 // 2025-12-15 00:00 UTC
        XCTAssertEqual(ProviderCard(p, timeZone: utc).usage.credit, "$12.40 left this cycle, resets Dec 15, 2025")
        XCTAssertEqual(ProviderCard(p, timeZone: utc).usage.budget, "")
        var a = status("idle")
        a.spend.hasBudgetLeft_p = true; a.spend.budgetLeftUsd = 30
        XCTAssertEqual(ProviderCard(a, timeZone: utc).usage.budget, "$30.00 of the budget left this month")
        XCTAssertEqual(ProviderCard(a, timeZone: utc).usage.credit, "")
    }

    // Task 2193: the routing modes' names, help and request body.
    func testRoutingModesNamesAndHelp() {
        XCTAssertEqual(ProviderCards.routingModes.map(\.name), ["Preferred always", "Preferred normally", "Preferred", "Fully balanced"])
        XCTAssertEqual(ProviderCards.routingModes.map(\.id), ["preferred-always", "preferred-normally", "preferred", "balanced"])
        XCTAssertEqual(ProviderCards.routingName("balanced"), "Fully balanced")
        XCTAssertTrue(ProviderCards.routingHelp("preferred-always").contains("alerted"))
        XCTAssertTrue(ProviderCards.routingHelp("preferred-normally").contains("critical_at"))
        XCTAssertTrue(ProviderCards.routingHelp("preferred").contains("warn_at"))
        XCTAssertTrue(ProviderCards.routingHelp("balanced").contains("reset time"))
        for m in ProviderCards.routingModes {
            XCTAssertTrue(ProviderCards.routingHelp(m.id).contains("respects fiscal restraint"))
        }
        XCTAssertTrue(ProviderCards.policyRoutingHelp.contains("routing mode"))
    }

    func testRoutingBodyAndRankSubtitle() {
        XCTAssertEqual(ProviderCards.routingBody("balanced"), "{\"routing\":\"balanced\"}")
        XCTAssertEqual(ProviderCards.rankLabel(0, routing: "preferred"), "Preferred provider")
        XCTAssertEqual(ProviderCards.rankLabel(0, routing: "balanced"), "Preferred provider (order only breaks ties)")
        XCTAssertEqual(ProviderCards.rankLabel(1, routing: "balanced"), "2nd (order only breaks ties)")
    }

    // MARK: live figures of a local model (task 4744)

    private func running(_ edit: (inout Mason_V1_ProviderLive) -> Void = { _ in }) -> Mason_V1_ProviderLive {
        var p = Mason_V1_ProviderLive()
        p.name = "qwen"; p.up = true; p.atMs = 1_000_000
        p.hasModelLoaded_p = true; p.modelLoaded = true
        p.hasRequestsRunning_p = true; p.requestsRunning = 1
        edit(&p)
        return p
    }

    func testLiveLinesOfARunningAccount() {
        let l = ProviderLiveLines(running { p in
            p.hasGpu_p = true; p.gpuPercent = 70.4
            p.hasMachineGpu_p = true; p.machineGpuPercent = 72
            p.hasCpu_p = true; p.cpuPercent = 3.1; p.cpuCoresUsed = 1.12; p.cores = 36
            p.hasMemoryUsed_p = true; p.memoryUsedBytes = 59 << 30
            p.hasMemoryMax_p = true; p.memoryMaxBytes = 100 << 30
            p.hasContext_p = true; p.contextUsed = 53_000; p.contextLimit = 200_000
            p.hasLastGenerationTps_p = true; p.lastGenerationTps = 58
            p.hasGenerationTps_p = true; p.generationTps = 12
            p.hasPromptTps_p = true; p.promptTps = 650
            p.hasCacheShare_p = true; p.cacheShare = 0.86
            p.hasRequestsWaiting_p = true; p.requestsWaiting = 2
        })
        XCTAssertEqual(l.state, "running, 1 request")
        XCTAssertFalse(l.failed)
        XCTAssertEqual(l.gpu, "GPU 70% · whole Mac 72%")
        XCTAssertEqual(l.cpu, "CPU 1.1 of 36 cores (3%)")
        XCTAssertEqual(l.memory, ProviderGauge(text: "memory 59 of 100 GB", fraction: 0.59))
        XCTAssertEqual(l.context, ProviderGauge(text: "context 53k of 200k tokens", fraction: 0.265))
        XCTAssertEqual(l.speed, "58 tok/s writing · 650 tok/s reading · 86% of the prompt from cache")
        XCTAssertEqual(l.waiting, "2 requests waiting")
    }

    func testLiveStatesAndMissingFigures() {
        let idle = ProviderLiveLines(running { $0.requestsRunning = 0; $0.hasRequestsWaiting_p = true })
        XCTAssertEqual(idle.state, "running, idle")
        // Nothing else was given: no other line at all, and no "0 requests waiting".
        XCTAssertNil(idle.graph)
        XCTAssertNil(idle.notMeasured)
        XCTAssertNil(idle.gpu)
        XCTAssertNil(idle.shared)
        XCTAssertNil(idle.cpu)
        XCTAssertNil(idle.memory)
        XCTAssertNil(idle.context)
        XCTAssertNil(idle.speed)
        XCTAssertNil(idle.waiting)

        XCTAssertEqual(ProviderLiveLines(running { $0.modelLoaded = false }).state, "running, model not loaded")
        let stopped = ProviderLiveLines(running { $0.up = false; $0.downReason = "connection refused" })
        XCTAssertEqual(stopped.state, "model server not answering: connection refused")
        XCTAssertTrue(stopped.failed)

        // Only some speed parts; a memory figure with no cap draws no bar; from 85 % it warns.
        XCTAssertEqual(ProviderLiveLines(running { $0.hasCacheShare_p = true; $0.cacheShare = 0.5 }).speed,
                       "50% of the prompt from cache")
        XCTAssertEqual(ProviderLiveLines(running { $0.hasMemoryUsed_p = true; $0.memoryUsedBytes = 19 << 30 }).memory,
                       ProviderGauge(text: "memory 19 GB", fraction: nil))
        let full = ProviderLiveLines(running {
            $0.hasMemoryUsed_p = true; $0.memoryUsedBytes = 85 << 30
            $0.hasMemoryMax_p = true; $0.memoryMaxBytes = 100 << 30
        })
        XCTAssertEqual(full.memory?.caution, true)
    }

    func testSharedAndRemoteAccounts() {
        let point = Mason_V1_ProviderLivePoint.with { $0.atMs = 1_000_000; $0.hasGpu_p = true; $0.gpuPercent = 40 }
        let shared = ProviderLiveLines(running { $0.sharedWith = ["b"]; $0.points = [point] }, labels: ["b": "Small model"])
        XCTAssertEqual(shared.shared, "shared with Small model, cannot be split")
        XCTAssertNotNil(shared.graph)
        let remote = ProviderLiveLines(running {
            $0.notMeasuredReason = "on marmot, not measured from here"; $0.points = [point]
        })
        XCTAssertEqual(remote.notMeasured, "on marmot, not measured from here")
        XCTAssertNil(remote.graph, "the reason stands in place of the graph")
    }

    func testGpuGraphPointsAndLabel() throws {
        func point(_ at: UInt64, _ gpu: Double?) -> Mason_V1_ProviderLivePoint {
            .with { $0.atMs = at; $0.hasGpu_p = gpu != nil; $0.gpuPercent = gpu ?? 0 }
        }
        let g = try XCTUnwrap(ProviderGpuGraph(
            points: [point(100_000, 90), point(400_000, 5), point(550_000, nil), point(700_000, 80), point(1_000_000, 70)],
            endMs: 1_000_000))
        // The first point is older than 10 minutes; the one with no GPU figure is not drawn as 0.
        XCTAssertEqual(g.samples, [.init(x: 0, y: 5), .init(x: 0.5, y: 80), .init(x: 1, y: 70)])
        XCTAssertEqual(g.label, "GPU over the last 10 minutes: now 70%, lowest 5%, highest 80%")
        XCTAssertNil(ProviderGpuGraph(points: [point(1_000_000, nil)], endMs: 1_000_000))
    }

    func testFixedScaleGraphPoints() {
        XCTAssertEqual(GraphLayout.fixedScale([.init(x: 0, y: 5), .init(x: 0.5, y: 100), .init(x: 1, y: 130)],
                                              top: 100, width: 200, height: 40),
                       [.init(x: 0, y: 38), .init(x: 100, y: 0), .init(x: 200, y: 0)])
    }

    func testServerButtonByStateSessionsAndPermission() {
        func row(_ state: String, sessions: UInt32 = 0, note: String = "") -> Mason_V1_ProviderLive {
            running { $0.canControl = true; $0.serverState = state; $0.sessionsRunning = sessions; $0.serverNote = note }
        }
        func control(_ r: Mason_V1_ProviderLive) -> ProviderServerControl? { ProviderServerControl(r, canAct: true) }

        let idle = control(row("running"))
        XCTAssertEqual(idle?.title, "Stop server")
        XCTAssertEqual(idle?.action, .stop)
        XCTAssertNil(idle?.ask, "no session: it stops at once")
        XCTAssertEqual(idle?.help, "Frees the model's memory. It starts again at the next login.")
        XCTAssertEqual(control(row("running", sessions: 1))?.ask,
                       .init(question: "1 task is using this model.", whenFinished: "Stop when it has finished"))
        XCTAssertEqual(control(row("running", sessions: 2))?.ask,
                       .init(question: "2 tasks are using this model.", whenFinished: "Stop when they have finished"))
        for state in ["stopped", "failed"] {
            XCTAssertEqual(control(row(state, sessions: 1))?.title, "Start server")
            XCTAssertEqual(control(row(state))?.action, .start)
            XCTAssertNil(control(row(state))?.help)
        }
        XCTAssertEqual(control(row("starting"))?.title, "Starting…")
        XCTAssertNil(control(row("starting"))?.action)
        XCTAssertEqual(control(row("stopping", sessions: 1))?.title, "Keep running")
        XCTAssertEqual(control(row("stopping", sessions: 1))?.action, .keepRunning)

        XCTAssertNil(ProviderServerControl(row("running"), canAct: false))
        XCTAssertNil(ProviderServerControl(nil, canAct: true))
        XCTAssertNil(control(running { $0.serverState = "running" }), "no can_control")

        // Stopped by the owner is not a fault; a server that fell over or a failed start is.
        let byOwner = ProviderLiveLines(running {
            $0.up = false; $0.canControl = true; $0.serverState = "stopped"; $0.serverNote = "stopped by the owner"
        })
        XCTAssertEqual(byOwner.state, "server stopped")
        XCTAssertEqual(byOwner.serverNote, "stopped by the owner")
        XCTAssertFalse(byOwner.failed)
        XCTAssertTrue(ProviderLiveLines(running {
            $0.up = false; $0.canControl = true; $0.serverState = "stopped"; $0.serverNote = "the server is not answering"
        }).failed)
        let failed = ProviderLiveLines(row("failed", note: "did not stop: busy"))
        XCTAssertTrue(failed.failed)
        XCTAssertTrue(failed.serverFailed)
        XCTAssertEqual(failed.serverNote, "did not stop: busy")
        XCTAssertNil(ProviderLiveLines(running()).serverNote)
    }

    func testASubscriptionAccountIsUnchanged() {
        var p = status("a")
        XCTAssertFalse(ProviderCard(p, timeZone: utc).local)
        XCTAssertEqual(ProviderCard(p, timeZone: utc).usage.age, "nothing reported yet")
        p.location = "local"
        XCTAssertTrue(ProviderCard(p, timeZone: utc).local)
    }

    @MainActor
    func testALiveAnswerChangesOnlyTheListedAccounts() {
        let m = MonitorModel()
        var local = false, other = false
        withObservationTracking { _ = m.providerLive.slot("qwen").row } onChange: { local = true }
        withObservationTracking { _ = m.providerLive.slot("claude").row } onChange: { other = true }
        var r = Mason_V1_CommandResult()
        r.id = "prov-live"; r.ok = true
        r.json = #"{"providers":[{"name":"qwen","up":true,"atMs":"5","unknownLater":1}]}"#
        m.handleProviders(r)
        XCTAssertEqual(m.providerLive.slot("qwen").row?.atMs, 5)
        XCTAssertTrue(local)
        XCTAssertFalse(other)
        // A daemon without the call: no notice, the last figures stay.
        r.ok = false; r.error = "not found"
        m.handleProviders(r)
        XCTAssertNil(m.providerNotice)
        XCTAssertNotNil(m.providerLive.slot("qwen").row)
    }

    @MainActor
    func testFollowingAsksOnlyWhileVisibleAndStopsWhenCancelled() async {
        let m = MonitorModel()
        var asked = 0
        m.sender = { c in if c.raw.path == "/providers/live" { asked += 1 } }
        m.scheduleResubscribe = { _ in }
        m.providerLiveInterval = .milliseconds(1)
        m.visible = false
        let following = Task { await m.followProviderLive() }
        // Once it follows, its first turn has run: it counts itself and looks in one step.
        await waitUntil("the follower") { m.providerLiveFollowers == 1 }
        XCTAssertEqual(asked, 0, "a hidden window asks for nothing")
        m.visible = true
        XCTAssertEqual(asked, 1, "becoming visible asks at once")
        await waitUntil("asking again") { asked >= 3 }
        following.cancel()
        await following.value
        let after = asked
        m.visible = false
        m.visible = true
        XCTAssertEqual(asked, after)
        XCTAssertEqual(m.providerLiveFollowers, 0)
    }

    @MainActor
    private func waitUntil(_ what: String, _ f: () -> Bool) async {
        for _ in 0..<3000 {
            if f() { return }
            try? await Task.sleep(for: .milliseconds(10))
        }
        XCTFail("timed out waiting for \(what)")
    }
}
