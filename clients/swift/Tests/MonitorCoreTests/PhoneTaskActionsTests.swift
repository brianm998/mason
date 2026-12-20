// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import MonitorCore

final class PhoneTaskActionsTests: XCTestCase {
    func testViewerAndEmptyGiveNone() {
        XCTAssertEqual(PhoneActions.group(allowed: ["cancel"], canAct: false), .none)
        XCTAssertEqual(PhoneActions.group(allowed: [], canAct: true), .none)
        XCTAssertEqual(PhoneActions.group(allowed: ["cancel"], canAct: true, hidden: ["cancel"]), .none)
    }

    func testOneAndThreeActionsAreButtonsInPriorityOrder() {
        XCTAssertEqual(PhoneActions.group(allowed: ["cancel"], canAct: true), .buttons(["cancel"]))
        XCTAssertEqual(PhoneActions.group(allowed: ["cancel", "land_now", "retry"], canAct: true),
                       .buttons(["land_now", "retry", "cancel"]))
    }

    func testFourOrMoreCollapseIntoAMenuAndUnknownOnesFollow() {
        let g = PhoneActions.group(allowed: ["cancel", "zzz", "land_now", "retry", "defer"], canAct: true)
        XCTAssertEqual(g, .menu(["land_now", "retry", "defer", "cancel", "zzz"]))
    }

    func testDestructive() {
        for a in ["cancel", "reject", "force", "skip_all_tests"] { XCTAssertTrue(PhoneActions.isDestructive(a), a) }
        for a in ["land_now", "retry", "approve", "defer"] { XCTAssertFalse(PhoneActions.isDestructive(a), a) }
    }

    func testSwipeItems() {
        XCTAssertEqual(PhoneSwipe.items(canAct: false, allowedActions: ["land_now", "cancel"]), [])
        XCTAssertEqual(PhoneSwipe.items(canAct: true, allowedActions: ["land_now", "cancel", "retry"]), [.landNow, .cancel])
        XCTAssertEqual(PhoneSwipe.items(canAct: true, allowedActions: ["cancel"]), [.cancel])
        XCTAssertEqual(PhoneSwipe.items(canAct: true, allowedActions: ["retry"]), [])
    }

    func testLogTailKeepsTheLastLines() {
        let all = (1...10).map { "l\($0)" }
        XCTAssertEqual(LogTail.lines(all, limit: 3), ["l8", "l9", "l10"])
        XCTAssertEqual(LogTail.lines(all, limit: 50), all)
        XCTAssertEqual(LogTail.lines(all, limit: 0), [])
    }

    func testLogTailFollowPinsUnpinsAndJumps() {
        var f = LogTailFollow()
        XCTAssertTrue(f.pinned)
        XCTAssertTrue(f.contentChanged().scroll)
        f.scrolled(offset: 500, content: 1000, viewport: 400)
        f.scrolled(offset: 100, content: 1000, viewport: 400)
        XCTAssertFalse(f.pinned)
        XCTAssertFalse(f.contentChanged().scroll)
        XCTAssertTrue(f.showsJump)
        XCTAssertTrue(f.jumped())
        XCTAssertTrue(f.pinned)
        XCTAssertFalse(f.showsJump)
    }
}
