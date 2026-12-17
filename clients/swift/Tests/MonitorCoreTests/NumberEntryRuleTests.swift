// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import MonitorCore

final class NumberEntryRuleTests: XCTestCase {
    func testParsesInRange() {
        XCTAssertEqual(NumberEntryRule.parse("60", range: 1...200), .value(60))
        XCTAssertEqual(NumberEntryRule.parse("1", range: 1...200), .value(1))
        XCTAssertEqual(NumberEntryRule.parse("200", range: 1...200), .value(200))
    }

    func testRejectsOutOfRange() {
        XCTAssertEqual(NumberEntryRule.parse("0", range: 1...200), .invalid("1 to 200"))
        XCTAssertEqual(NumberEntryRule.parse("201", range: 1...200), .invalid("1 to 200"))
        XCTAssertEqual(NumberEntryRule.parse("-3", range: 1...200), .invalid("1 to 200"))
    }

    func testRejectsNonNumber() {
        XCTAssertEqual(NumberEntryRule.parse("", range: 0...10), .invalid("0 to 10"))
        XCTAssertEqual(NumberEntryRule.parse("abc", range: 0...10), .invalid("0 to 10"))
        XCTAssertEqual(NumberEntryRule.parse("3.5", range: 0...10), .invalid("0 to 10"))
    }

    func testTrimsWhitespace() {
        XCTAssertEqual(NumberEntryRule.parse("  42 \n", range: 1...50), .value(42))
    }

    func testRangeHint() {
        XCTAssertEqual(NumberEntryRule.hint(5...3600), "5 to 3600")
    }
}
