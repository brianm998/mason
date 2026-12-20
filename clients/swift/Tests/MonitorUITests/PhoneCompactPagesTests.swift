// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// Task #2314: the phone's compact Landing, Landed, Health and Settings pages, drawn offscreen at
/// 375 and 393 points in light and dark, and measured so no row is wider than the screen. A
/// horizontal ScrollView takes any width, so the fit check cannot see one; the exit script greps
/// the compact branches for it. Nothing is shown on screen.
@MainActor
final class PhoneCompactPagesTests: XCTestCase {
    private let widths: [CGFloat] = [393, 375]

    private func item(_ t: UInt64, batch: UInt64 = 0) -> Mason_V1_TaskLanding {
        var i = Mason_V1_TaskLanding()
        i.task = t; i.key = "#\(t)"; i.title = "Task number \(t) with a rather long title that must wrap"; i.project = "web"
        if batch > 0 { i.status = "in_batch"; i.batch = batch; i.standing = "verifying" }
        else { i.status = "queued"; i.position = UInt32(t); i.why = "behind 1 batch" }
        return i
    }

    private func model() -> MonitorModel {
        let m = MonitorModel()
        m.connected = true
        var card = Mason_V1_ProjectLanding()
        card.project = "a-project-with-a-long-name"
        card.items = [item(1, batch: 3), item(2, batch: 3), item(4)]
        var b = Mason_V1_BatchLine()
        b.id = 3; b.running = true; b.phase = "running suites"
        b.members = ([1, 2] as [UInt64]).map { var x = Mason_V1_BatchMember(); x.task = $0; x.standing = "verifying"; return x }
        var s = Mason_V1_BatchSuiteProgress(); s.name = "unit"
        b.suites = [s]
        card.batches = [b]
        var l = LandingView()
        l.cards = [card]
        m.landing = l

        var c = Mason_V1_LandedCard()
        c.id = 9; c.key = "T-9"; c.title = "A landed task with a long title"; c.landedMs = 1_000_000; c.priority = "normal"
        var g = Mason_V1_LandedGroup(); g.release = "v1.0"; g.cards = [c]
        var col = Mason_V1_LandedColumn(); col.project = "alpha"; col.groups = [g]
        var col2 = col; col2.project = "beta"
        var lv = LandedView(); lv.columns = [col, col2]
        m.landed = lv
        return m
    }

    private func needed<V: View>(_ view: V, width: CGFloat, dark: Bool) -> CGSize {
        let host = NSHostingController(rootView: view.environment(\.theme, Theme(dark: dark, scale: 1)))
        return host.sizeThatFits(in: CGSize(width: width, height: 10_000))
    }

    private func render<V: View>(_ view: V, width: CGFloat, dark: Bool) -> CGImage? {
        let r = ImageRenderer(content: view.environment(\.theme, Theme(dark: dark, scale: 1)).frame(width: width, height: 700))
        r.scale = 1
        return r.cgImage
    }

    private func check<V: View>(_ name: String, _ view: @autoclosure () -> V) {
        for width in widths {
            for dark in [false, true] {
                XCTAssertNotNil(render(view(), width: width, dark: dark), "\(name) renders at \(width)")
                let size = needed(view(), width: width, dark: dark)
                XCTAssertLessThanOrEqual(size.width, width + 0.5, "\(name) needs \(size.width) of \(width)")
            }
        }
    }

    func testLandingAndLandedFitTheScreen() {
        let m = model()
        check("landing", LandingPage(model: m, compact: true))
        check("landed", LandedPage(model: m, nowMs: 2_000_000, compact: true))
        m.landed = LandedView()
        check("landed empty", LandedPage(model: m, compact: true))
    }

    func testHealthAndSettingsFitTheScreen() {
        let m = model()
        check("health", HealthPage(model: m, compact: true))
        check("settings", SettingsPage(model: m, compact: true))
    }

    func testDetailPagesFitTheScreen() {
        let m = model()
        check("batch", LandingBatchPage(model: m, id: 3, compact: true))
        check("history", LandingHistoryPage(model: m, project: "web", compact: true))
        check("debts", LandingDebtsPage(model: m, project: "web", compact: true))
    }

    func testPhoneCardShowsPriority() {
        var c = TaskCardContent()
        c.id = 5; c.key = "#5"; c.project = "web"; c.title = "A title"; c.priority = "urgent"
        for size in [TaskCardSize.xs, .s, .m] {
            let card = TaskCard(content: c, size: size)
            for dark in [false, true] {
                XCTAssertNotNil(render(card, width: 400, dark: dark), "card \(size.name) renders")
            }
        }
        var plain = c
        plain.priority = ""
        for size in TaskCardSize.allCases {
            XCTAssertEqual(TaskCardLayout.fit(content: c, size: size), TaskCardLayout.fit(content: plain, size: size), "fit at \(size.name)")
        }
    }

    func testPhoneTaskPageShowsPriorityRow() {
        let m = model()
        var r = Mason_V1_TaskRow()
        r.id = 4; r.key = "#4"; r.title = "Task"; r.project = "web"; r.state = "developing"; r.priority = "high"
        var d = TaskDetailView()
        d.row = r; d.canSetPriority = true
        m.taskDetail = d
        check("task page", TaskDetailPage(model: m, id: 4, compact: true))
    }
}
