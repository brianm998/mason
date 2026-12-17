// SPDX-License-Identifier: GPL-3.0-or-later

import CoreGraphics
import MasonProtocol
import XCTest

@testable import MonitorCore

/// Task #2216: the shared task card's sizes, its content from the three sources, and which lines fit.
@MainActor
final class TaskCardTests: XCTestCase {
    typealias L = TaskCardLayout.Line

    /// A card with every field set.
    private func full() -> TaskCardContent {
        var c = TaskCardContent()
        c.id = 7; c.key = "#7"; c.project = "mason"; c.title = "Fix the thing"; c.state = "developing"; c.status = "running"
        c.activity = "writing code"; c.step = "develop"; c.check = "check: 3/9 tests"; c.doing = "running tests"
        c.model = "deep (Opus medium)"; c.stateSinceMs = 1000; c.typical = "usually 15 to 20 min"
        c.runOn = "runs on marmot"; c.account = "main"
        c.blockers = [TaskCardLink(id: 2, state: "landed")]; c.blocks = [TaskCardLink(id: 9)]
        c.issue = 5; c.issueURL = "https://example.com/5"; c.canApprove = true
        c.summary = String(repeating: "word ", count: 80); c.proposal = "agent · blocks · pipeline"
        c.testImmune = true; c.diagnosis = "ready"
        return c
    }

    func testTheSixBoxes() {
        XCTAssertEqual(TaskCardSize.allCases.map { [$0.box.width, $0.box.height] },
                       [[88, 40], [128, 56], [192, 92], [256, 128], [320, 180], [384, 254]])
        XCTAssertEqual(TaskCardSize.allCases.map(\.name), ["XS", "S", "M", "L", "XL", "XXL"])
        XCTAssertEqual(TaskCardSize(name: "XL"), .xl)
        XCTAssertNil(TaskCardSize(name: "huge"))
        // The line budget grows with the size.
        let budgets = TaskCardSize.allCases.map(\.lineBudget)
        XCTAssertEqual(budgets, budgets.sorted())
        XCTAssertEqual(budgets.first, 0)
    }

    /// Task #2835: the box grows with the text zoom; what a size shows does not change.
    func testTheBoxGrowsWithTheZoomAndTheLinesDoNot() {
        for size in TaskCardSize.allCases {
            XCTAssertEqual(size.box(zoom: 1), size.box)
            XCTAssertEqual(size.box(zoom: 1.5).width, size.box.width * 1.5, accuracy: 0.001, size.name)
            XCTAssertEqual(size.box(zoom: 1.5).height, size.box.height * 1.5, accuracy: 0.001, size.name)
            var c = full()
            c.countText = "3 of 9"
            let one = TaskCardLayout.fit(content: c, size: size, width: size.box.width, zoom: 1)
            for z in [1.5, 2.0] {
                let f = TaskCardLayout.fit(content: c, size: size, width: size.box(zoom: z).width, zoom: z)
                XCTAssertEqual(f.lines, one.lines, "\(size.name) zoom \(z)")
                XCTAssertEqual(f.titleLines, one.titleLines)
                XCTAssertEqual(f.height, one.height * CGFloat(z), accuracy: 0.001)
                XCTAssertLessThanOrEqual(f.height, size.box(zoom: z).height + 0.001)
            }
        }
    }

    func testOldScalePreferencesMapToSizes() {
        let table: [(Double, TaskCardSize)] = [(0.75, .xs), (1, .s), (1.25, .m), (1.5, .m), (2, .l), (2.5, .xl), (3, .xxl)]
        for (scale, size) in table { XCTAssertEqual(TaskCardSize(legacyScale: scale), size, "scale \(scale)") }
        XCTAssertEqual(TaskCardSize(legacyScale: .nan), .s)
        let prefs = MemoryPreferences()
        prefs.setDouble(2.5, for: "taskGraph.scale")
        let m = MonitorModel(preferences: prefs)
        XCTAssertEqual(m.taskGraphSize, .xl, "the old key stands in until a new size is chosen")
        m.stepTaskCardSize(view: "graph", up: true, legacyScaleKey: MonitorModel.GraphKeys.scale)
        XCTAssertEqual(m.taskGraphSize, .xxl)
        XCTAssertEqual(MonitorModel(preferences: prefs).taskGraphSize, .xxl)
    }

    func testTheSizeControlsStopAtXSAndXXL() {
        let m = MonitorModel(preferences: MemoryPreferences())
        XCTAssertEqual(m.taskCardSize(view: "sidebar"), .s, "the default is S")
        for _ in 0..<10 { m.stepTaskCardSize(view: "sidebar", up: false) }
        XCTAssertEqual(m.taskCardSize(view: "sidebar"), .xs)
        XCTAssertFalse(m.canStepTaskCardSize(view: "sidebar", up: false))
        XCTAssertTrue(m.canStepTaskCardSize(view: "sidebar", up: true))
        for _ in 0..<10 { m.stepTaskCardSize(view: "sidebar", up: true) }
        XCTAssertEqual(m.taskCardSize(view: "sidebar"), .xxl)
        XCTAssertFalse(m.canStepTaskCardSize(view: "sidebar", up: true))
        XCTAssertEqual(m.taskCardSize(view: "landed"), .s, "each view keeps its own size")
    }

    func testXSKeepsTheKeyLineAndBarOnly() {
        let f = TaskCardLayout.fit(content: full(), size: .xs)
        XCTAssertEqual(f.lines, [])
        XCTAssertEqual(f.titleLines, 0)
        XCTAssertFalse(f.showCount)
        XCTAssertLessThanOrEqual(f.height, TaskCardSize.xs.box.height)
    }

    func testSShowsTheTitleOnOneLine() {
        var c = full()
        c.title = String(repeating: "long ", count: 30)
        let f = TaskCardLayout.fit(content: c, size: .s)
        XCTAssertEqual(f.lines, [.title])
        XCTAssertEqual(f.titleLines, 1)
    }

    func testMAddsTheActivityAndTheCount() {
        var c = full()
        c.countText = "3 of 9"
        let f = TaskCardLayout.fit(content: c, size: .m)
        XCTAssertEqual(f.lines, [.title, .activity])
        XCTAssertTrue(f.showCount)
        c.countText = ""
        c.title = String(repeating: "long ", count: 30)
        let two = TaskCardLayout.fit(content: c, size: .m)
        XCTAssertEqual(two.titleLines, 2)
        XCTAssertEqual(two.lines, [.title, .activity])
        XCTAssertFalse(two.showCount)
    }

    func testTheActivityGivesWayBeforeTheTitleWhenTheCountTakesRoom() {
        var c = full()
        c.countText = "3 of 9"
        c.title = String(repeating: "long ", count: 30)
        let f = TaskCardLayout.fit(content: c, size: .m)
        XCTAssertEqual(f.titleLines, 2)
        XCTAssertEqual(f.lines, [.title])
    }

    func testLAddsTimeModelAndStep() {
        let f = TaskCardLayout.fit(content: full(), size: .l)
        XCTAssertEqual(f.lines, [.title, .activity, .time, .model, .step])
        XCTAssertFalse(f.shows(.check))
    }

    func testXLAddsItsLinesWhenTheyFit() {
        var c = TaskCardContent()
        c.id = 1; c.key = "#1"; c.title = "t"; c.runOn = "runs on marmot"; c.account = "main"
        c.blockers = [TaskCardLink(id: 2)]; c.issue = 5; c.canApprove = true; c.check = "check"
        let f = TaskCardLayout.fit(content: c, size: .xl)
        XCTAssertEqual(f.lines, [.title, .check, .runOn, .account, .blockers, .issue, .approve])
    }

    func testLinesDropInTheStatedOrder() {
        // At XL a full card has 152 pt of lines in 98 pt: the issue, blockers, account, run-on and doing go, in that order.
        var c = full()
        c.summary = ""; c.blocks = []; c.proposal = ""; c.testImmune = false; c.diagnosis = ""
        let f = TaskCardLayout.fit(content: c, size: .xl)
        XCTAssertEqual(f.lines, [.title, .activity, .time, .model, .step, .check, .approve])
        // With the count line above the bar there is one line less room: the check goes too.
        c.countText = "3 of 9"
        let g = TaskCardLayout.fit(content: c, size: .xl)
        XCTAssertEqual(g.lines, [.title, .activity, .time, .model, .step, .approve])
        XCTAssertTrue(g.showCount)
    }

    func testXXLDropsTheSummaryBlocksAndProposalFirst() {
        let f = TaskCardLayout.fit(content: full(), size: .xxl)
        XCTAssertFalse(f.shows(.summary))
        XCTAssertFalse(f.shows(.blocks))
        XCTAssertFalse(f.shows(.proposal))
        XCTAssertTrue(f.shows(.title) && f.shows(.activity) && f.shows(.time) && f.shows(.model))
    }

    func testXXLShowsTheSummaryInAsManyLinesAsFit() {
        var c = TaskCardContent()
        c.id = 1; c.key = "#1"; c.title = "t"; c.summary = String(repeating: "word ", count: 80)
        c.blocks = [TaskCardLink(id: 3)]; c.proposal = "agent"; c.testImmune = true
        let f = TaskCardLayout.fit(content: c, size: .xxl)
        XCTAssertEqual(f.lines, [.title, .summary, .blocks, .proposal, .marks])
        XCTAssertEqual(f.summaryLines, 8)
        XCTAssertLessThanOrEqual(f.height, TaskCardSize.xxl.box.height)
        var short = c
        short.summary = "one line"
        XCTAssertEqual(TaskCardLayout.fit(content: short, size: .xxl).summaryLines, 1)
    }

    func testEverySizeFitsItsBox() {
        for count in ["", "3 of 9"] {
            var c = full()
            c.countText = count
            for size in TaskCardSize.allCases {
                let f = TaskCardLayout.fit(content: c, size: size)
                XCTAssertLessThanOrEqual(f.height, size.box.height, "\(size.name) count '\(count)'")
            }
        }
    }

    func testAFluidWidthWrapsTheTitleByItsWidth() {
        var c = full()
        c.title = String(repeating: "x", count: 60)
        let wide = TaskCardLayout.fit(content: c, size: .m, width: 600)
        let narrow = TaskCardLayout.fit(content: c, size: .m, width: 100)
        XCTAssertEqual(wide.titleLines, 1)
        XCTAssertEqual(narrow.titleLines, 2)
        XCTAssertLessThan(wide.height, narrow.height, "a fluid card is as tall as the lines that fit")
    }

    func testContentFromARow() {
        var r = TaskRow()
        r.id = 12; r.key = "#12"; r.title = "t"; r.project = "p"; r.state = "proposed"; r.activity = "waiting for you"
        r.display = "deep (Opus medium)"; r.model = "opus"; r.typical = "usually 15 to 20 min"; r.stateSinceMs = 1_000
        r.account = "work"; r.runOnOverride = "marmot"; r.blocks = [30]
        var link = Mason_V1_BlockerLink(); link.task = 4; link.state = "landed"
        r.blockerLinks = [link]; r.blockers = [4]
        r.issue = 8; r.issueURL = "https://example.com/8"; r.proposal = "agent"; r.testImmune = true
        r.allowedActions = ["approve"]
        let c = TaskCardContent(row: r, canAct: true)
        XCTAssertEqual(c.model, "deep (Opus medium)")
        XCTAssertEqual(c.blockers, [TaskCardLink(id: 4, state: "landed")])
        XCTAssertEqual(c.blockers.first?.text, "#4 (landed)")
        XCTAssertEqual(c.blocks, [TaskCardLink(id: 30)])
        XCTAssertTrue(c.canApprove)
        XCTAssertFalse(TaskCardContent(row: r, canAct: false).canApprove)
        XCTAssertEqual(c.runOn, "runs on marmot")
        XCTAssertEqual(c.account, "work")
        XCTAssertEqual(TaskCardContent(row: r, showAccount: false).account, "")
        XCTAssertEqual(c.marks, "immune to testing")
        XCTAssertEqual(c.timeText(now: 1_000 + 12 * 60_000), "12 min, usually 15 to 20 min")
        XCTAssertEqual(c.status, "waiting")
    }

    func testContentFromANodeUsesItsRowWhenSetAndItsOwnFieldsWhenNot() {
        var n = Mason_V1_GraphNode()
        n.id = 3; n.key = "#3"; n.title = "own title"; n.project = "web"; n.state = "developing"; n.status = "running"
        n.statusText = "writing code"; n.step = "develop"; n.summary = "what it does"
        var need = Mason_V1_GraphNeed(); need.id = 2; need.state = "landed"
        n.needs = [need]
        let own = TaskCardContent(node: n)
        XCTAssertEqual(own.title, "own title")
        XCTAssertEqual(own.activity, "writing code")
        XCTAssertEqual(own.blockers, [TaskCardLink(id: 2, state: "landed")])
        XCTAssertEqual(own.summary, "what it does")
        XCTAssertEqual(own.model, "")
        XCTAssertEqual(own.status, "running")
        var r = TaskRow()
        r.id = 3; r.key = "#3"; r.title = "row title"; r.project = "web"; r.state = "developing"; r.display = "deep"; r.account = "main"
        n.row = r
        let withRow = TaskCardContent(node: n)
        XCTAssertEqual(withRow.title, "row title")
        XCTAssertEqual(withRow.model, "deep")
        XCTAssertEqual(withRow.account, "main")
        XCTAssertEqual(withRow.summary, "what it does", "the summary comes from the node")
        XCTAssertEqual(withRow.status, "running")
        // Every field optional: a node with nothing but an id still lays out.
        var bare = Mason_V1_GraphNode()
        bare.id = 9
        for size in TaskCardSize.allCases {
            XCTAssertLessThanOrEqual(TaskCardLayout.fit(content: TaskCardContent(node: bare), size: size).height, size.box.height)
        }
    }

    func testContentFromALandedCard() {
        var l = Mason_V1_LandedCard()
        l.id = 5; l.key = "#5"; l.title = "done"; l.batch = 12
        let c = TaskCardContent(landed: l)
        XCTAssertEqual(c.status, "done")
        XCTAssertEqual(c.activity, "landed in batch #12")
        XCTAssertNil(c.timeText(now: 0))
        XCTAssertEqual(TaskCardLayout.fit(content: c, size: .m).lines, [.title, .activity])
    }

    func testGeometryTakesItsCardBoxFromTheSize() {
        var v = TaskGraphView()
        var a = Mason_V1_GraphNode(); a.id = 1; a.slot = 0
        var b = Mason_V1_GraphNode(); b.id = 2; b.slot = 1
        v.nodes = [a, b]
        for size in TaskCardSize.allCases {
            let g = TaskGraphGeometry(v, size: size)
            XCTAssertEqual(g.cardSize, size.box)
            XCTAssertEqual(g.cardRect(slot: 1, lane: 0).minX - g.cardRect(slot: 0, lane: 0).maxX, 12, accuracy: 0.001)
        }
    }
}
