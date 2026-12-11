// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import SwiftUI
import XCTest

@testable import MonitorCore
@testable import MonitorUI

/// Task 2315: the phone task page, rendered offscreen (no window, no timing).
@MainActor
final class PhoneTaskPageTests: XCTestCase {
    private func row(actions: [String]) -> TaskRow {
        var r = TaskRow()
        r.id = 9
        r.key = "#9"
        r.title = "Phone task"
        r.project = "web"
        r.state = "running"
        r.allowedActions = actions
        return r
    }

    private func size<V: View>(_ v: V, width: CGFloat = 390) -> CGSize {
        NSHostingController(rootView: v.environment(\.theme, Theme(dark: false, scale: 1)))
            .sizeThatFits(in: CGSize(width: width, height: 10_000))
    }

    private func model(owner: Bool, actions: [String], card: Bool = false) -> MonitorModel {
        let m = MonitorModel()
        m.connected = true
        m.isOwner = owner
        var d = TaskDetailView()
        d.row = row(actions: actions)
        if card {
            var c = Mason_V1_DecisionCard()
            c.ask = "Pick one"
            c.hash = "h"
            var o = Mason_V1_CardOption()
            o.label = "A"
            c.options = [o]
            d.card = c
            d.hasCard = true
        }
        m.taskDetail = d
        return m
    }

    func testThePhonePageWithAPendingDecisionRenders() {
        let m = model(owner: true, actions: ["cancel"], card: true)
        let compact = size(TaskDetailPage(model: m, id: 9, compact: true))
        XCTAssertGreaterThan(compact.height, 0)
        let entry = size(PhoneDecisionEntry(model: m, task: 9, card: m.taskDetail!.card))
        XCTAssertGreaterThan(entry.height, 0)
    }

    func testSixActionsDrawABarAndAViewerGetsNone() {
        let all = ["land_now", "retry", "defer", "cancel", "skip_test", "diagnose"]
        let owner = model(owner: true, actions: all)
        let viewer = model(owner: false, actions: all)
        func bar(_ m: MonitorModel) -> CGSize {
            size(ActionButtons(model: m, row: m.taskDetail!.row, asBottomBar: true), width: 390)
        }
        XCTAssertGreaterThan(bar(owner).height, 20, "the Actions menu and Chat are drawn")
        XCTAssertLessThan(bar(viewer).height, 1, "a viewer has no bar")
        XCTAssertEqual(PhoneActions.group(allowed: all, canAct: true), .menu(["land_now", "retry", "skip_test", "defer", "diagnose", "cancel"]))
        XCTAssertEqual(PhoneActions.group(allowed: all, canAct: false), .none)
    }

    func testCollapsibleSectionAndLogTailRender() {
        let m = model(owner: true, actions: [])
        XCTAssertGreaterThan(size(PhoneCollapsibleSection("Plan") { Text("body") }).height, 0)
        m.live.liveLog = ["a", "b", "c"]
        XCTAssertGreaterThan(size(LogTailView(model: m, live: m.live)).height, 0)
    }
}
