// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest

@testable import MonitorCore

/// Task #2209: the badge's look and the bar's ticks and tip, apart from any view.
final class TaskBadgeStyleTests: XCTestCase {
    private func badge(_ kind: String, _ level: String, also: [String] = []) -> Mason_V1_TaskBadge {
        var b = Mason_V1_TaskBadge()
        b.kind = kind; b.level = level; b.text = "text"; b.detail = "detail"; b.also = also
        return b
    }

    func testIconAndLevelPerKind() throws {
        let expect: [(String, String, String, TaskBadgeStyle.Level)] = [
            ("quiet", "warn", "zzz", .warn), ("waiting_long", "warn", "hourglass", .warn),
            ("slow", "warn", "clock", .warn), ("circling", "act", "repeat", .act),
            ("needs_you", "act", "questionmark.bubble", .act), ("held", "info", "pause", .info),
        ]
        for (k, l, sym, lvl) in expect {
            let s = try XCTUnwrap(TaskBadgeStyle(badge(k, l)), k)
            XCTAssertEqual(s.symbol, sym); XCTAssertEqual(s.level, lvl); XCTAssertNil(s.count)
        }
    }

    func testHeldIsNeverAWarningEvenWithAnUnknownLevel() throws {
        XCTAssertEqual(try XCTUnwrap(TaskBadgeStyle(badge("held", "weird"))).level, .info)
    }

    func testAlsoShowsTheCountOfProblems() throws {
        XCTAssertEqual(try XCTUnwrap(TaskBadgeStyle(badge("slow", "warn", also: ["quiet", "held"]))).count, 3)
    }

    func testNoBadgeWhenUnset() {
        XCTAssertNil(TaskBadgeStyle(nil))
        XCTAssertNil(TaskBadgeStyle(Mason_V1_TaskBadge()))
        XCTAssertNil(TaskBadgeStyle(Mason_V1_GraphNode().hasBadge ? Mason_V1_TaskBadge() : nil))
    }

    func testSpokenAndHoverLines() throws {
        let s = try XCTUnwrap(TaskBadgeStyle(badge("slow", "warn")))
        XCTAssertEqual(s.spoken, "text. detail")
        XCTAssertEqual(s.hoverLines, ["text", "detail"])
    }

    private func develop(todo: [String], done: UInt32 = 0, total: UInt32 = 0, check: Bool = false) -> ProgressCell {
        var c = ProgressCell()
        c.step = "develop"; c.state = .part; c.done = done; c.total = total
        c.totalSource = total > 0 ? .sourceReported : .sourceNone
        c.todo = todo.map { var t = Mason_V1_TodoItem(); t.status = $0; return t }
        if check {
            var l = Mason_V1_CheckLine(); l.n = 1
            c.checks = [l]
            var sub = Mason_V1_ProgressSub(); sub.name = "tests"; sub.done = 50; sub.total = 100
            c.subs = [sub]
        }
        return c
    }

    func testTicksFromTodo() throws {
        let bar = try XCTUnwrap(GraphProgressBar(cells: [develop(todo: ["done", "doing", "pending", "pending"])], status: "running"))
        XCTAssertEqual(bar.segments[0].ticks, [0.25, 0.5, 0.75])
        XCTAssertEqual(bar.segments[0].fraction, 0.25)
    }

    func testOpenCheckFillsTheCurrentItemsShare() throws {
        let bar = try XCTUnwrap(GraphProgressBar(cells: [develop(todo: ["done", "doing", "pending", "pending"], check: true)], status: "running"))
        XCTAssertEqual(bar.segments[0].fraction, 0.375, accuracy: 1e-9)
    }

    func testNoTicksOutsideDevelopOrWithoutTodo() throws {
        var c = develop(todo: ["done", "doing"]); c.step = "test"
        XCTAssertEqual(try XCTUnwrap(GraphProgressBar(cells: [c], status: "running")).segments[0].ticks, [])
        XCTAssertEqual(try XCTUnwrap(GraphProgressBar(cells: [develop(todo: [])], status: "running")).segments[0].ticks, [])
    }

    func testTipPositionAndFade() throws {
        var c = develop(todo: [], done: 50, total: 200); c.updatedAtMs = 10_000; c.staleAfterMs = 1000
        let tip = try XCTUnwrap(GraphProgressBar(cells: [c], status: "running")).segments[0].tip
        XCTAssertEqual(tip?.position, 0.25)
        XCTAssertEqual(tip?.opacity(nowMs: 10_000), 1)
        XCTAssertEqual(try XCTUnwrap(tip?.opacity(nowMs: 10_500)), 0.5, accuracy: 1e-9)
        XCTAssertEqual(tip?.opacity(nowMs: 12_000), 0)
        XCTAssertEqual(tip?.flashing(nowMs: 10_100, reduceMotion: false), true)
        XCTAssertEqual(tip?.flashing(nowMs: 10_100, reduceMotion: true), false)
        XCTAssertEqual(tip?.flashing(nowMs: 11_000, reduceMotion: false), false)
    }

    func testTipIsAtTheLeftEdgeWithNoTotalAndAbsentWhenNotRunning() throws {
        var c = develop(todo: []); c.updatedAtMs = 5; c.staleAfterMs = 10
        XCTAssertEqual(try XCTUnwrap(GraphProgressBar(cells: [c], status: "running")).segments[0].tip?.position, 0)
        var f = c; f.state = .filled
        XCTAssertNil(try XCTUnwrap(GraphProgressBar(cells: [f], status: "running")).segments[0].tip)
    }
}
