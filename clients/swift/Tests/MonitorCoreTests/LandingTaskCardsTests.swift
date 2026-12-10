// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest

@testable import MonitorCore

/// Task #2220: the Landing task card's size from width, content and extras. Pure.
final class LandingTaskCardsTests: XCTestCase {
    func testTaskCardSizeChangesAtEachThreshold() {
        XCTAssertEqual(LandingCards.taskCardSize(innerWidth: 100), .m)
        XCTAssertEqual(LandingCards.taskCardSize(innerWidth: 259), .m)
        XCTAssertEqual(LandingCards.taskCardSize(innerWidth: 260), .l)
        XCTAssertEqual(LandingCards.taskCardSize(innerWidth: 339), .l)
        XCTAssertEqual(LandingCards.taskCardSize(innerWidth: 340), .xl)
        XCTAssertEqual(LandingCards.taskCardSize(innerWidth: 439), .xl)
        XCTAssertEqual(LandingCards.taskCardSize(innerWidth: 440), .xxl)
        XCTAssertEqual(LandingCards.taskCardSize(innerWidth: 900), .xxl)
        XCTAssertEqual(LandingCards.taskCardSize(innerWidth: .nan), .m)
    }

    func testInnerWidthTakesTheCardPaddingOffTwice() {
        XCTAssertEqual(LandingCards.innerWidth(cardWidth: 300, padding: 8), 284)
        XCTAssertEqual(LandingCards.innerWidth(cardWidth: 10, padding: 8), 0)
    }

    func testAnItemWithoutARowStillMakesACard() {
        var i = Mason_V1_TaskLanding()
        i.task = 7; i.key = "#7"; i.title = "Seven"; i.status = "queued"
        var c = LandingCards.taskContent(i)
        XCTAssertEqual(c.id, 7); XCTAssertEqual(c.key, "#7"); XCTAssertEqual(c.title, "Seven")
        XCTAssertEqual(c.status, "waiting")
        i.status = "in_batch"
        c = LandingCards.taskContent(i)
        XCTAssertEqual(c.status, "running")
    }

    func testTheRowWinsOverTheItemsOwnFields() {
        var i = Mason_V1_TaskLanding()
        i.task = 7; i.key = "#7"; i.title = "item title"; i.status = "queued"
        var r = Mason_V1_TaskRow()
        r.id = 7; r.key = "#7"; r.title = "row title"; r.state = "developing"; r.project = "web"
        i.row = r
        let c = LandingCards.taskContent(i)
        XCTAssertEqual(c.title, "row title")
        XCTAssertEqual(c.status, "running")
        XCTAssertEqual(c.project, "web")
    }

    func testExtrasSayStandingOrPlaceAndWhy() {
        var i = Mason_V1_TaskLanding()
        i.status = "in_batch"; i.standing = "verifying"
        XCTAssertEqual(LandingCards.extras(i), "verifying")
        i.status = "queued"; i.position = 2; i.why = "behind 1 batch"
        XCTAssertEqual(LandingCards.extras(i), "queued #2, behind 1 batch")
        i.why = ""
        XCTAssertEqual(LandingCards.extras(i), "queued #2")
    }
}
