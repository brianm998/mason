// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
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

    func testOtherPolicySwitchesBetweenSpeedAndFiscalRestraint() {
        XCTAssertEqual(ProviderCards.otherPolicy("speed"), "fiscal-restraint")
        XCTAssertEqual(ProviderCards.otherPolicy("fiscal-restraint"), "speed")
        XCTAssertEqual(ProviderCards.otherPolicy("spending"), "speed")
    }
}
