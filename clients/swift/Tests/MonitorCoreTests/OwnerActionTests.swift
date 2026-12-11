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
}
