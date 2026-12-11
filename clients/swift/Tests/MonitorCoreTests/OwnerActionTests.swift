// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest
import MasonProtocol
@testable import MonitorCore

final class OwnerActionTests: XCTestCase {
    func item(_ name: String, scope: String = "repo", status: String, ticked: Bool = false, encode: String = "") -> Mason_V1_OwnerActionItem {
        var i = Mason_V1_OwnerActionItem()
        i.name = name; i.scope = scope; i.status = status; i.ticked = ticked
        i.how = "do \(name)"; i.encode = encode
        return i
    }

    func fixture() -> Mason_V1_TaskDetailView {
        var d = Mason_V1_TaskDetailView()
        d.ownerAction = [
            item("KEY", status: "present", encode: "base64"),
            item("TEAM", scope: "var", status: "missing"),
            item("PUB", status: "cant_verify"),
            item("Publish", scope: "manual", status: "ticked", ticked: true),
        ]
        return d
    }

    func testOwnerActionRowsAndStatusText() {
        let rows = OwnerAction.rows(fixture())
        XCTAssertEqual(rows.map(\.chip), ["Present", "Missing", "Can't verify: tick when done", "Done"])
        XCTAssertEqual(rows.map(\.kind), ["secret", "variable", "secret", "step"])
        XCTAssertEqual(rows[0].encoding, "Encoding: base64")
        XCTAssertEqual(rows[1].encoding, "")
        XCTAssertEqual(rows[1].how, "do TEAM")
    }

    func testOwnerActionDoneOnlyOnItemsNotDone() {
        XCTAssertEqual(OwnerAction.rows(fixture()).map(\.canTick), [false, true, true, false])
    }

    func testOwnerActionProgressAndSummary() {
        let d = fixture()
        XCTAssertEqual(OwnerAction.progressLine(d), "2 of 4 done")
        XCTAssertEqual(OwnerAction.summaryText("owner action", detail: d), "owner action: 2 of 4 done")
        XCTAssertEqual(OwnerAction.summaryText("waiting for #3", detail: d), "waiting for #3")
        XCTAssertEqual(OwnerAction.summaryText("owner action", detail: Mason_V1_TaskDetailView()), "owner action")
    }

    func testOwnerActionCommandsNameTaskAndItem() {
        let t = OwnerAction.tickRequest(task: 7, item: "A \"b\"")
        XCTAssertEqual(t.method, "POST")
        XCTAssertEqual(t.path, "/tasks/7/tick")
        XCTAssertEqual(t.json, "{\"item\":\"A \\\"b\\\"\"}")
        XCTAssertEqual(OwnerAction.parseTickId(t.id)?.task, 7)
        XCTAssertEqual(OwnerAction.parseTickId(t.id)?.item, "A \"b\"")
        let h = OwnerAction.helpRequest(task: 7, item: "TEAM")
        XCTAssertEqual(h.path, "/tasks/7/help")
        XCTAssertEqual(h.json, "{\"item\":\"TEAM\"}")
        XCTAssertEqual(OwnerAction.helpRequest(task: 7).json, "{}")
    }

    func testOwnerActionControlsHiddenOnlyForOwnerActionTask() {
        let o = OwnerAction.controls(fixture())
        XCTAssertFalse(o.skipAllTesting); XCTAssertFalse(o.runsOn); XCTAssertFalse(o.cpu)
        XCTAssertFalse(o.steps); XCTAssertFalse(o.stepSquares)
        XCTAssertTrue(o.cancel); XCTAssertTrue(o.addBlocker)
        let c = OwnerAction.controls(Mason_V1_TaskDetailView())
        XCTAssertTrue(c.skipAllTesting && c.runsOn && c.cpu && c.steps && c.stepSquares)
    }

    @MainActor func testOwnerActionTickRefusalShowsOnItsRow() {
        let m = MonitorModel()
        var r = Mason_V1_CommandResult()
        r.id = OwnerAction.tickRequest(task: 7, item: "TEAM").id
        r.ok = false; r.error = "TEAM is missing"
        m.handleOwnerAction(result: r)
        XCTAssertEqual(m.ownerActionErrors["7:TEAM"], "TEAM is missing")
        r.ok = true; r.error = ""
        m.handleOwnerAction(result: r)
        XCTAssertNil(m.ownerActionErrors["7:TEAM"])
    }

    // MARK: cards (#2329)

    func block(_ kind: String, text: String = "", run: String = "", host: String = "", dir: String = "",
               file: String = "", action: String = "", label: String = "") -> Mason_V1_OwnerActionBlock {
        var b = Mason_V1_OwnerActionBlock()
        b.kind = kind; b.text = text; b.run = run; b.host = host; b.dir = dir; b.file = file
        b.action = action; b.label = label
        return b
    }

    func testInlineRunsSplitCodeSpans() {
        XCTAssertEqual(OwnerAction.inlineRuns("run `ls` now"), [.plain("run "), .code("ls"), .plain(" now")])
        XCTAssertEqual(OwnerAction.inlineRuns("`a` and `b`"), [.code("a"), .plain(" and "), .code("b")])
        XCTAssertEqual(OwnerAction.inlineRuns("odd ` tick"), [.plain("odd ` tick")])
        XCTAssertEqual(OwnerAction.inlineRuns("empty `` span"), [.plain("empty `` span")])
        XCTAssertEqual(OwnerAction.inlineRuns(""), [])
    }

    func testRowsCarryAllFourBlockKinds() {
        var i = item("A", status: "missing")
        i.blocks = [
            block("text", text: "do `x`"),
            block("command", run: "ls", host: "marmot", dir: "~/g"),
            block("edit", text: "a=1", file: "/etc/x.toml", action: "replace"),
            block("content", text: "body", label: "the key"),
        ]
        var d = Mason_V1_TaskDetailView()
        d.ownerAction = [i]
        let r = OwnerAction.rows(d)[0]
        XCTAssertEqual(r.number, 1)
        XCTAssertEqual(r.blocks, [
            .text([.plain("do "), .code("x")]),
            .command(run: "ls", caption: "on marmot in ~/g"),
            .edit(file: "/etc/x.toml", action: "replace the file with", content: "a=1"),
            .content(label: "the key", text: "body"),
        ])
        XCTAssertEqual(OwnerAction.caption(host: "", dir: ""), "")
        XCTAssertEqual(OwnerAction.block(block("edit", file: "f", action: "add")),
                       .edit(file: "f", action: "add these lines", content: ""))
    }

    func testDoneOnlyWhenNotDoneAndUndoOnlyWithCanUntick() {
        var a = item("A", status: "missing")
        var b = item("B", status: "ticked", ticked: true); b.canUntick = true
        let c = item("C", status: "ticked", ticked: true)
        a.canUntick = false
        var d = Mason_V1_TaskDetailView(); d.ownerAction = [a, b, c]
        let rows = OwnerAction.rows(d)
        XCTAssertEqual(rows.map(\.canTick), [true, false, false])
        XCTAssertEqual(rows.map(\.canUndo), [false, true, false])
    }

    func testCardCollapsedOnlyWhenDoneAndNotExpanded() {
        let rows = OwnerAction.rows(fixture())
        XCTAssertFalse(OwnerAction.isCollapsed(rows[1], expanded: false))
        XCTAssertTrue(OwnerAction.isCollapsed(rows[3], expanded: false))
        XCTAssertFalse(OwnerAction.isCollapsed(rows[3], expanded: true))
    }

    func testClosingText() {
        XCTAssertNil(OwnerAction.closingText(closesAtMs: 0, nowMs: 5))
        XCTAssertEqual(OwnerAction.closingText(closesAtMs: 12_000, nowMs: 1_000), "All done: closes in 11 s")
        XCTAssertEqual(OwnerAction.closingText(closesAtMs: 12_000, nowMs: 11_500), "All done: closes in 1 s")
        XCTAssertEqual(OwnerAction.closingText(closesAtMs: 12_000, nowMs: 20_000), "All done: closes in 0 s")
        var d = fixture(); d.ownerActionClosesAtMs = 12_000
        XCTAssertEqual(OwnerAction.progressLine(d, nowMs: 2_000), "All done: closes in 10 s")
        d.ownerActionClosesAtMs = 0
        XCTAssertEqual(OwnerAction.progressLine(d, nowMs: 2_000), "2 of 4 done")
    }

    func testTaskSectionShowsSummaryForOwnerActionTask() {
        var d = fixture(); d.body = "- Done: `mason task tick 1 A`"; d.ownerActionSummary = "Set up signing"
        XCTAssertEqual(OwnerAction.taskText(d), "Set up signing")
        var code = Mason_V1_TaskDetailView(); code.body = "the body"
        XCTAssertEqual(OwnerAction.taskText(code), "the body")
    }

    func testUntickRequestUsesTheTickResultId() {
        let u = OwnerAction.untickRequest(task: 7, item: "A")
        XCTAssertEqual(u.path, "/tasks/7/untick")
        XCTAssertEqual(OwnerAction.parseTickId(u.id)?.item, "A")
    }
}
