// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import MonitorCore

/// Task #2314: the phone graph's pinch steps the card size by a pure rule.
final class TaskGraphPinchTests: XCTestCase {
    func testPinchOutStepsUpPinchInStepsDownSmallOnesDoNothing() {
        XCTAssertEqual(TaskGraphPinch.steps(scale: 1.6), 1)
        XCTAssertEqual(TaskGraphPinch.steps(scale: 0.5), -1)
        XCTAssertEqual(TaskGraphPinch.steps(scale: 1.0), 0)
        XCTAssertEqual(TaskGraphPinch.steps(scale: 1.25), 0)
        XCTAssertEqual(TaskGraphPinch.steps(scale: 0.8), 0)
        XCTAssertEqual(TaskGraphPinch.steps(scale: .nan), 0)
        XCTAssertEqual(TaskGraphPinch.steps(scale: 0), 0)
    }
}
