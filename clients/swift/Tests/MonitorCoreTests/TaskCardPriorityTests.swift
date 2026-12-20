// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest

@testable import MonitorCore

/// Task #3332: the card carries the task's priority from `TaskRow.priority`.
final class TaskCardPriorityTests: XCTestCase {
    private func content(_ priority: String) -> TaskCardContent {
        var r = Mason_V1_TaskRow()
        r.id = 7; r.key = "#7"; r.project = "mason"; r.title = "A title that is long enough to wrap onto two lines"
        r.state = "queued"; r.priority = priority
        return TaskCardContent(row: r)
    }

    func testContentCarriesThePriority() {
        XCTAssertEqual(content("urgent").priority, "urgent")
        XCTAssertEqual(content("").priority, "")
        XCTAssertNil(content("").priorityWord(size: .xl))
    }

    func testSpokenLabelSaysThePriority() {
        for p in ["urgent", "high", "normal", "low"] {
            XCTAssertEqual(content(p).spokenPriority, "priority \(p)")
        }
        XCTAssertEqual(content("").spokenPriority, "")
    }

    func testNormalIsQuietAtSmallSizes() {
        XCTAssertNil(content("normal").priorityWord(size: .xs))
        XCTAssertNil(content("normal").priorityWord(size: .s))
        XCTAssertFalse(content("normal").showsPriorityMark)
        XCTAssertEqual(content("normal").priorityWord(size: .m), "Normal")
        XCTAssertEqual(content("high").priorityWord(size: .s), "High")
        XCTAssertEqual(content("urgent").priorityWord(size: .xl), "Urgent")
        XCTAssertEqual(content("low").priorityWord(size: .xxl), "Low")
        // XS: a mark and no word.
        XCTAssertNil(content("urgent").priorityWord(size: .xs))
        XCTAssertTrue(content("urgent").showsPriorityMark)
    }

    func testFitStillHoldsTheKeyLine() {
        for size in TaskCardSize.allCases {
            let base = TaskCardLayout.fit(content: content(""), size: size)
            for p in ["urgent", "high", "normal", "low"] {
                let f = TaskCardLayout.fit(content: content(p), size: size)
                XCTAssertEqual(f, base, "\(p) at \(size.name)")
                XCTAssertLessThanOrEqual(f.height, size.box.height, "\(p) at \(size.name)")
            }
        }
    }
}
