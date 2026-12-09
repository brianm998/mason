// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest

@testable import MonitorCore

/// Task #2147: the segments of a task graph card's progress bar.
final class GraphProgressBarTests: XCTestCase {
    private func cell(_ state: Mason_V1_ProgressCell.State, done: UInt32 = 0, total: UInt32 = 0,
                      source: Mason_V1_Source = .sourceNone) -> ProgressCell {
        var c = ProgressCell()
        c.step = "develop"; c.state = state; c.done = done; c.total = total; c.totalSource = source
        return c
    }

    func testFilledPartAndEmptyGiveFractionsAndKinds() throws {
        let bar = try XCTUnwrap(GraphProgressBar(
            cells: [cell(.filled), cell(.part, done: 50, total: 200, source: .sourceReported), cell(.empty)],
            status: "running"))
        XCTAssertEqual(bar.segments.map(\.fraction), [1, 0.25, 0])
        XCTAssertEqual(bar.segments.map(\.kind), [.solid, .solid, .track])
    }

    func testAHistoryTotalIsTypical() throws {
        let bar = try XCTUnwrap(GraphProgressBar(
            cells: [cell(.part, done: 5, total: 10, source: .sourceHistory)], status: "running"))
        XCTAssertEqual(bar.segments, [GraphProgressBar.Segment(fraction: 0.5, kind: .typical)])
    }

    func testNoTotalAndHatchedAreTrackOnly() throws {
        let bar = try XCTUnwrap(GraphProgressBar(cells: [cell(.part, done: 3), cell(.hatched)], status: "waiting"))
        XCTAssertEqual(bar.segments.map(\.kind), [.track, .track])
        XCTAssertEqual(bar.segments.map(\.fraction), [0, 0])
    }

    func testNoBarWithoutCellsOrForFinishedTasks() {
        XCTAssertNil(GraphProgressBar(cells: [], status: "running"))
        for s in ["done", "landed", "failed", "canceled", "problem"] {
            XCTAssertNil(GraphProgressBar(cells: [cell(.filled)], status: s), s)
        }
    }

    func testRunningCountAndSpokenLabel() throws {
        var c = cell(.part, done: 212, total: 340, source: .sourceReported)
        c.unit = "tests"
        let bar = try XCTUnwrap(GraphProgressBar(cells: [c], status: "running"))
        XCTAssertTrue(bar.countText.hasPrefix("212 of 340 tests"), bar.countText)
        XCTAssertTrue(bar.spoken.hasPrefix("develop, running"))
        XCTAssertTrue(GraphHoverPanel(Mason_V1_GraphNode()).accessibilityLabel(key: "#1", running: bar.spoken).contains("develop, running"))
    }
}
