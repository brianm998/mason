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

    /// Task #4844: a red card with a problem, a green one with CI and releases, a paused one.
    private func projectsModel() -> MonitorModel {
        let m = MonitorModel()
        var w = Mason_V1_ServerMessage()
        w.welcome = .with { $0.protocol = 2; $0.owner = true }
        m.apply(w)
        m.connected = true
        m.header = .with {
            $0.projectPlacements = [.with {
                $0.project = "a-project-with-a-long-name"
                $0.placement = .with { $0.mode = "remote"; $0.source = "project"; $0.own = true; $0.settable = true }
            }]
        }
        let counts = ["stuck", "queued", "developing", "testing", "landing", "exploring", "review", "failed"].map { s in
            var c = Mason_V1_ProjectCard()
            c.counts = [.with { $0.state = s; $0.count = 12345; $0.label = s }]
            return c.counts[0]
        }
        var red = Mason_V1_ProjectCard()
        red.project = "a-project-with-a-long-name"
        red.active = true
        red.counts = counts
        red.health = .with {
            $0.level = "error"; $0.line = "The base is red"; $0.open = "mason://landing"
            $0.problems = [.with {
                $0.kind = "red_base"; $0.key = "k"; $0.open = "mason://landing"; $0.fixState = "ready"; $0.diagnosisID = 5
                $0.line = "The base branch has been red since the last landing batch of twelve tasks"
            }]
        }
        red.ci = .with { $0.state = "none"; $0.setup = .none }
        red.release = .with { $0.known = true; $0.configured = false }
        var green = Mason_V1_ProjectCard()
        green.project = "green"
        green.active = true
        green.health = .with { $0.level = "ok" }
        green.ci = .with {
            $0.state = "rerunning"; $0.sha = "0374173abcdef"; $0.sinceMs = 1
            $0.url = "https://github.com/o/r/actions/runs/7"
            $0.fullState = "red"; $0.fullLine = "Full CI: red a1ad6d7 2 h ago, 200 behind, another running"
            $0.fullURL = "https://github.com/o/r/actions/runs/8"
        }
        green.release = .with { $0.known = true; $0.configured = true; $0.latest = "app 1.2.3 build 45 is ready to download" }
        var paused = green
        paused.project = "paused"
        paused.active = false
        paused.paused = true
        m.projectCards = .with { $0.cards = [red, green, paused] }
        return m
    }

    /// The named frames of a view laid out in a hosting view that is never put in a window.
    private func frames<V: View>(_ view: V, width: CGFloat) -> [String: CGRect] {
        var got: [String: CGRect] = [:]
        let host = NSHostingView(rootView: AnyView(
            view.environment(\.theme, Theme(dark: false, scale: 1)).environment(\.features, .phone)
                .frame(width: width, height: 3000)
                .onPreferenceChange(LayoutFrames.self) { got = $0 }))
        host.frame = CGRect(x: 0, y: 0, width: width, height: 3000)
        for _ in 0..<8 {
            host.layoutSubtreeIfNeeded()
            RunLoop.main.run(until: Date().addingTimeInterval(0.03))
        }
        return got
    }

    func testProjectsPageFitsTheScreen() {
        let m = projectsModel()
        let cards = m.projectCards?.cards ?? []
        func grid(compact: Bool) -> some View {
            ProjectCardsGrid(model: m, contents: m.projectCardContents, cards: cards, compact: compact)
                .environment(\.features, .phone)
        }
        check("projects page", ProjectsPage(model: m, compact: true).environment(\.features, .phone))
        check("project cards", grid(compact: true))
        for (i, c) in m.projectCardContents.enumerated() {
            check("card \(c.project)", ProjectCardView(model: m, content: c, card: cards[i]).environment(\.features, .phone))
        }
        // A lazy grid answers any proposed width, so the cards' own laid-out frames are read: each
        // is as wide as the screen (or the landscape split's right pane) less the page padding.
        let pad = Theme(dark: false, scale: 1).spacingLarge
        for width in widths + [600] {
            let f = frames(ProjectsPage(model: m, compact: true), width: width)
            for c in cards {
                XCTAssertEqual(f["card:\(c.project)"]?.width ?? 0, width - 2 * pad, accuracy: 0.5, "\(c.project) at \(width)")
            }
        }
        // The Mac's cards keep one fixed width whatever they are given.
        let mac = frames(ProjectsPage(model: m), width: 600)
        XCTAssertEqual(mac["card:green"]?.width ?? 0, CGFloat(LandingCards.initialWidth), accuracy: 0.5)

        // The sheets a card opens.
        m.openProblemSheet(project: "a-project-with-a-long-name", key: "k", diagnosis: 5)
        m.diagnosisView = .with {
            $0.id = "5"
            $0.card = """
                {"ask":"Fix the red base?","why":"A test broke in the last landing batch.","evidence":["a log line"],
                 "links":["https://github.com/o/r/actions/runs/7"],"route_models":{"deep":"model-a, high","strong":"model-b, max"},
                 "options":[{"label":"Make the change","recommended":true,"action":{"action":"fix","route_hint":"deep",
                 "route_why":"a small change in one file","parts":[{"title":"Fix the test","plan":"Change it","files":["a/b.rs"]}]}}]}
                """
        }
        check("make fixes", MakeFixesSheet(model: m).environment(\.features, .phone))
        let rows = [ExpressRow(task: 1, key: "#1", title: "A task with a rather long title that must wrap", batch: 3,
                               outcome: "Lands now without the tests still running", canLand: true)]
        var express = ExpressDialog(project: "a-project-with-a-long-name", rows: rows, runningBatch: 3, batchTasks: [1], pauseActive: true)
        func expressView(_ d: ExpressDialog) -> some View {
            ExpressDialogView(dialog: .constant(d), pause: {}, end: {}, confirm: {}, cancel: {})
                .environment(\.features, .phone)
        }
        check("express", expressView(express))
        express.screen = .landNow
        check("express list", expressView(express))
        let resume = ResumeTestingDialog(project: "a-project-with-a-long-name", landed: 31, setSize: 84, scope: "landing")
        let resumeView = ResumeTestingDialogView(dialog: resume, confirm: {}, cancel: {})
        check("resume testing", resumeView.environment(\.features, .phone))
        check("testing pause", TestingPauseDialogView(
            dialog: .constant(TestingPauseDialog(project: "web")), confirm: {}, cancel: {}).environment(\.features, .phone))

        // The Mac's minimum sizes stay.
        XCTAssertGreaterThanOrEqual(needed(MakeFixesSheet(model: m).environment(\.features, .mac), width: 375, dark: false).width, 520)
        let macExpress = ExpressDialogView(dialog: .constant(express), pause: {}, end: {}, confirm: {}, cancel: {})
        XCTAssertGreaterThanOrEqual(needed(macExpress.environment(\.features, .mac), width: 375, dark: false).width, 460)
        XCTAssertGreaterThanOrEqual(needed(resumeView.environment(\.features, .mac), width: 375, dark: false).width, 460)
    }
}
