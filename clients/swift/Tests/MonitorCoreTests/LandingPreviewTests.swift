// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest

@testable import MonitorCore

final class LandingPreviewTests: XCTestCase {
    private func project(_ name: String, landing: Int = 0, queued: Int = 0) -> Mason_V1_ProjectLanding {
        .with {
            $0.project = name
            $0.items = (0..<(landing + queued)).map { i in
                .with {
                    $0.task = UInt64(i + 1)
                    $0.key = "#\(i + 1)"
                    $0.status = i < landing ? "in_batch" : "queued"
                }
            }
            if landing > 0 {
                $0.batches = [.with {
                    $0.id = 7
                    $0.running = true
                    $0.phase = "verifying"
                    $0.phaseWords = "running suites"
                    $0.stateText = "running suites: lint on GitHub"
                    $0.tasks = (1...landing).map(UInt64.init)
                }]
            }
        }
    }

    func testCapsUseLandingCardOrderAndCountEverythingPastTheCaps() throws {
        let cards = [
            project("echo", queued: 1), project("delta", queued: 2), project("charlie", landing: 3),
            project("bravo", queued: 3), project("alpha", landing: 6, queued: 2), project("idle"),
        ]
        let preview = LandingPreview(cards: cards)
        XCTAssertEqual(preview.projects.map(\.name), Array(LandingCards.layout(cards).cards.prefix(3).map(\.project)))
        XCTAssertEqual(preview.projects.map(\.name), ["alpha", "bravo", "charlie"])
        XCTAssertEqual(preview.moreProjects, 2)
        let first = try XCTUnwrap(preview.projects.first)
        XCTAssertEqual(first.batches.map(\.title), ["Batch #7"])
        XCTAssertEqual(first.batches.map(\.line), ["running suites"])
        XCTAssertEqual(first.queuedCount, 2)
        XCTAssertEqual(first.moreBatches, 0)
        XCTAssertEqual(preview.projects[1].batches.count, 0)
        XCTAssertEqual(preview.projects[2].moreBatches, 0)
    }

    func testHomeShowsThreeBatchCardsInLandingOrderAndCountsTheRest() throws {
        var card = project("alpha", queued: 4)
        card.batches = ([9, 3, 8, 5, 1, 2] as [UInt64]).map { id in
            .with { $0.id = id; $0.running = id != 8; $0.cardText = "batch \(id)"; $0.tasks = [id] }
        }
        let first = try XCTUnwrap(LandingPreview(cards: [card]).projects.first)
        XCTAssertEqual(first.batches.map(\.id), [9, 3, 5])
        XCTAssertEqual(first.batches, LandingCards.runningBatches(card.batches).prefix(3).map(LandingCards.batchCard))
        XCTAssertEqual(first.moreBatches, 2)
        XCTAssertEqual(first.queuedCount, 4)
    }

    func testFrozenProjectShowsTheFreezeHoldAndDrain() throws {
        var frozen = project("frozen")
        frozen.freezes = [.with { $0.reason = "base failed"; $0.fixNote = "Fix #42 is testing" }]
        frozen.holds = ["operator pause", ""]
        frozen.drainHold = "not forming: held for the masond update"
        let preview = LandingPreview(cards: [frozen, project("idle")])
        let card = try XCTUnwrap(preview.projects.first)
        XCTAssertEqual(card.name, "frozen")
        XCTAssertEqual(card.problems.map(\.line), [
            "not forming: held for the masond update", "Frozen: base failed · Fix #42 is testing",
            "Held: operator pause",
        ])
        XCTAssertEqual(card.queuedCount, 0)
    }

    func testWaitingAndEmptyAreDistinct() {
        let waiting = LandingPreview(cards: [project("c"), project("a"), project("b")])
        XCTAssertTrue(waiting.projects.isEmpty)
        XCTAssertEqual(waiting.idleLine, "Idle: a, b, c")
        XCTAssertFalse(waiting.isEmpty)
        let empty = LandingPreview(cards: [])
        XCTAssertTrue(empty.isEmpty)
        XCTAssertNil(empty.idleLine)
        XCTAssertEqual(empty.moreProjects, 0)
    }

    @MainActor
    func testLandingIsSubscribedOnVisibleHomeAndLanding() {
        let model = MonitorModel(preferences: MemoryPreferences())
        XCTAssertTrue(MonitorConnection.subscribe(for: model).views.contains(.landing))
        model.openLanding(project: "alpha")
        XCTAssertEqual(model.page, .landing)
        XCTAssertEqual(model.landingFocus, "alpha")
        XCTAssertTrue(MonitorConnection.subscribe(for: model).views.contains(.landing))
        model.visible = false
        XCTAssertFalse(MonitorConnection.subscribe(for: model).views.contains(.landing))
        model.goHome()
        XCTAssertNil(model.landingFocus)
    }

    /// #3166: a Home landing card is at least twice the width of a size S task card.
    func testHomeCardMinimumWidthIsTwiceTheTaskCard() {
        for zoom in [1.0, 1.5] {
            let taskCard = TaskCardSize.s.box(zoom: zoom).width
            XCTAssertGreaterThanOrEqual(LandingPreview.cardMinimumWidth(zoom: zoom, spacing: 12), 2 * taskCard)
        }
        XCTAssertGreaterThanOrEqual(LandingPreview.cardWidthInTaskCards, 2)
    }
}
