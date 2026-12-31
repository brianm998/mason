// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
@testable import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// Decision 2889: the Project view drawn offscreen (ImageRenderer; nothing is put on screen), one card per tone.
@MainActor
final class ProjectsPageSnapshotTests: XCTestCase {
    private func card(_ name: String, active: Bool, level: String) -> Mason_V1_ProjectCard {
        var c = Mason_V1_ProjectCard()
        c.project = name
        c.active = active
        c.health = .with { $0.level = level; if level != "ok" { $0.line = "A thing is wrong"; $0.open = "mason://landing" } }
        c.counts = [.with { $0.state = "developing"; $0.count = 2; $0.label = "Developing" }]
        c.release = .with { $0.configured = false }
        return c
    }

    private func render(dark: Bool, cards: [Mason_V1_ProjectCard]) -> [UInt8]? {
        let m = MonitorModel()
        m.isOwner = true
        let theme = Theme(dark: dark, scale: 1)
        let grid = ProjectCardsGrid(model: m, contents: cards.map { ProjectCardContent($0, canAct: true) }, cards: cards)
            .frame(width: 900).padding()
            .background(theme.background)
        let r = ImageRenderer(content: grid.environment(\.theme, theme))
        r.scale = 1
        guard let cg = r.cgImage, cg.width > 50, cg.height > 50 else { return nil }
        return NSBitmapImageRep(cgImage: cg).representation(using: .png, properties: [:]).map { [UInt8]($0) }
    }

    func testOneCardPerToneDrawsInLightAndDark() {
        let cards = [
            card("idle", active: false, level: "ok"),
            card("fine", active: true, level: "ok"),
            card("worry", active: true, level: "warn"),
            card("broken", active: true, level: "error"),
        ]
        let light = render(dark: false, cards: cards)
        let dark = render(dark: true, cards: cards)
        XCTAssertNotNil(light)
        XCTAssertNotNil(dark)
        XCTAssertNotEqual(light, dark)
    }

    func testTonesDrawDifferently() {
        let a = render(dark: false, cards: [card("p", active: true, level: "ok")])
        let b = render(dark: false, cards: [card("p", active: true, level: "error")])
        XCTAssertNotEqual(a, b)
    }

    /// Decision 3656: an idle card with a failed release is not drawn grey.
    func testAnIdleCardWithAFailedReleaseIsNotGrey() {
        var failed = card("p", active: false, level: "error")
        failed.health.line = "p 1.0.0 build 3 failed: build failed (14:05)"
        failed.release = .with { $0.configured = true; $0.known = true; $0.latest = failed.health.line }
        var quiet = failed
        quiet.health.level = "ok"
        let red = render(dark: false, cards: [failed])
        XCTAssertNotNil(red)
        XCTAssertNotEqual(red, render(dark: false, cards: [quiet]))
    }

    func testTheTopBarButtonOpensTheProjectView() {
        // The button's action is `model.go(.projects)`; its identifier is what the UI tests look for.
        let m = MonitorModel()
        m.go(.projects)
        XCTAssertEqual(m.page, .projects)
        XCTAssertEqual(ProjectCardContent.buttonIdentifier, "nav:projects")
    }

    /// Task 3061: a card with each CI state draws, and red draws differently from the others.
    func testCiCardDrawsForEachState() {
        var images: [String: [UInt8]] = [:]
        for state in ["green", "running", "red", "rerunning", "unknown", "none"] {
            var c = card("p", active: true, level: "ok")
            c.ci = .with { $0.state = state; $0.sha = "0374173abcdef"; $0.url = state == "none" ? "" : "https://github.com/o/r/actions/runs/7" }
            guard let img = render(dark: false, cards: [c]) else { return XCTFail("no image for \(state)") }
            XCTAssertNotNil(render(dark: true, cards: [c]), state)
            images[state] = img
        }
        XCTAssertNotEqual(images["red"], images["rerunning"])
        XCTAssertNotEqual(images["red"], images["green"])
        XCTAssertNotEqual(images["none"], images["unknown"])

        // Task 4598: a project with no CI draws its button, and one being set up says so.
        var bare = card("p", active: true, level: "ok")
        bare.ci = .with { $0.state = "none"; $0.setup = .none }
        var settingUp = bare
        settingUp.ci.setup = .settingUp
        let offered = render(dark: false, cards: [bare])
        let underWay = render(dark: false, cards: [settingUp])
        XCTAssertNotNil(offered)
        XCTAssertNotNil(underWay)
        XCTAssertNotEqual(offered, images["none"])
        XCTAssertNotEqual(underWay, offered)
        XCTAssertNotNil(render(dark: true, cards: [bare, settingUp]))
        for c in [bare, settingUp] {
            let view = ProjectCardView(model: ownerModel(), content: ProjectCardContent(c, canAct: true), card: c)
                .frame(width: CGFloat(LandingCards.initialWidth))
            XCTAssertNotNil(frames(of: view, width: CGFloat(LandingCards.initialWidth))["ci-setup:p"])
        }
    }

    /// #4842: the card draws the flaky and confirming lines (also at the phone's width), and the
    /// list draws a test with and without a fix task.
    func testFlakyLinesAndTheListDraw() {
        var c = card("mason", active: true, level: "ok")
        c.ci = .with { $0.state = "green" }
        let bare = render(dark: false, cards: [c])
        c.developConfirming = "1 fixed test being confirmed on develop (#4 17/20)"
        let confirming = render(dark: false, cards: [c])
        c.developFlaky = .with { $0.line = "2 flaky tests being fixed on develop (#7), 1 with no fix task" }
        let both = render(dark: false, cards: [c])
        XCTAssertNotNil(both)
        XCTAssertNotEqual(bare, confirming)
        XCTAssertNotEqual(confirming, both)
        XCTAssertNotNil(render(dark: true, cards: [c]))
        for width in [CGFloat(LandingCards.initialWidth), 343] {
            let view = ProjectCardView(model: ownerModel(), content: ProjectCardContent(c, canAct: true), card: c)
            let f = frames(of: view, width: width)
            guard let lines = f["base-tests:mason"], let box = f["card:mason"] else { return XCTFail("no frames: \(f.keys)") }
            XCTAssertGreaterThanOrEqual(lines.minX, box.minX, "\(width)")
            XCTAssertLessThanOrEqual(lines.maxX, box.maxX + 0.5, "\(width)")
        }

        func list(_ t: Mason_V1_FlakyTest) -> [UInt8]? {
            let theme = Theme(dark: false, scale: 1)
            let view = FlakyTestsList(model: ownerModel(), project: "mason", rows: [FlakyTestRow(t)])
                .frame(width: 343).background(theme.background)
            let r = ImageRenderer(content: view.environment(\.theme, theme))
            r.scale = 1
            guard let cg = r.cgImage else { return nil }
            return NSBitmapImageRep(cgImage: cg).representation(using: .png, properties: [:]).map { [UInt8]($0) }
        }
        var t = Mason_V1_FlakyTest()
        t.suite = "cargo-workspace"; t.test = "it::flaky::sometimes"; t.flakes = 3; t.cause = "race"
        let unfixed = list(t)
        t.fixTask = 7; t.fixState = "developing"
        let fixed = list(t)
        XCTAssertNotNil(unfixed)
        XCTAssertNotNil(fixed)
        XCTAssertNotEqual(unfixed, fixed)
    }

    // MARK: layout (frames read from the views' own preferences; nothing is put on screen)

    private func ownerModel() -> MonitorModel {
        let m = MonitorModel()
        var w = Mason_V1_ServerMessage()
        w.welcome = .with { $0.protocol = 2; $0.owner = true }
        m.apply(w)
        m.header = .with {
            $0.projectPlacements = [.with {
                $0.project = "mason"
                $0.placement = .with { $0.mode = "remote"; $0.source = "project"; $0.own = true; $0.settable = true }
            }]
        }
        return m
    }

    private func frames<V: View>(of view: V, width: CGFloat) -> [String: CGRect] {
        var got: [String: CGRect] = [:]
        let theme = Theme(dark: false, scale: 1)
        let root = view
            .environment(\.theme, theme)
            .frame(width: width)
            .onPreferenceChange(LayoutFrames.self) { got = $0 }
        let r = ImageRenderer(content: root)
        r.scale = 1
        _ = r.cgImage
        return got
    }

    func testManyTilesWrapInsideTheCell() {
        let states = ["stuck", "queued", "developing", "testing", "landing", "exploring", "blocked", "held", "review", "failed", "done", "paused"]
        var big = card("mason", active: true, level: "ok")
        big.counts = states.map { s in .with { $0.state = s; $0.count = 12345; $0.label = s } }
        let other = card("star", active: true, level: "ok")
        let cards = [big, other]
        let m = ownerModel()
        let cell = CGFloat(LandingCards.initialWidth)
        // A plain HStack of cells, as the grid lays them out (a LazyVGrid reports no preferences offscreen).
        let grid = HStack(alignment: .top, spacing: 16) {
            ForEach(Array(cards.enumerated()), id: \.offset) { _, c in
                ProjectCardView(model: m, content: ProjectCardContent(c, canAct: true), card: c).frame(width: cell)
            }
        }
        let f = frames(of: grid, width: 900)
        guard let tiles = f["tiles:mason"], let tile = f["tile:mason:stuck"] else { return XCTFail("no frames: \(f.keys)") }
        for name in ["mason", "star"] {
            guard let card = f["card:\(name)"] else { return XCTFail("no card frame: \(f.keys)") }
            XCTAssertLessThanOrEqual(card.width, cell + 0.5, name)
        }
        XCTAssertLessThanOrEqual(tiles.width, cell + 0.5)
        XCTAssertGreaterThan(tiles.height, tile.height * 1.5, "the tiles use more than one row")
    }

    func testBottomBandPlacesParts() {
        let m = ownerModel()
        var c = card("mason", active: true, level: "ok")
        c.counts = []
        let view = ProjectCardView(model: m, content: ProjectCardContent(c, canAct: true), card: c)
            .frame(width: CGFloat(LandingCards.initialWidth))
        let f = frames(of: view, width: CGFloat(LandingCards.initialWidth))
        guard let band = f["band"], let ex = f["express"], let pa = f["pause"], let ch = f["change"], let ro = f["runs-on"]
        else { return XCTFail("no frames: \(f.keys)") }
        XCTAssertGreaterThan(ex.minX, band.midX)
        XCTAssertLessThan(pa.maxX, band.midX)
        XCTAssertGreaterThanOrEqual(ex.minY, ch.maxY)
        XCTAssertGreaterThanOrEqual(pa.minY, ch.maxY)
        XCTAssertGreaterThanOrEqual(ch.minY, ro.maxY)
        XCTAssertEqual(ch.minX, ro.minX, accuracy: 0.5)
        for dx in [0, 0.25, 0.33, 0.5, 0.67] as [CGFloat] {
            let shifted = view.offset(x: dx)
            let g = frames(of: shifted, width: CGFloat(LandingCards.initialWidth))
            guard let r = g["runs-on"], let t = g["placement-text"], let c = g["change"]
            else { XCTFail("no frames at \(dx): \(g.keys)"); continue }
            XCTAssertEqual(r.minY, t.minY, accuracy: 0.5, "offset \(dx)")
            XCTAssertGreaterThanOrEqual(c.minY, t.maxY, "offset \(dx)")
        }
    }

    func testPlacementTextWrapsByWords() {
        let m = ownerModel()
        let narrow = PlacementControl(model: m, scope: .project("mason"), stacked: true).frame(width: 200)
        let f = frames(of: narrow, width: 200)
        guard let text = f["placement-text"], let change = f["change"] else { return XCTFail("no frames: \(f.keys)") }
        XCTAssertGreaterThanOrEqual(change.minY, text.maxY)
        let line = NSFont.systemFont(ofSize: 20).boundingRectForFont.height * 2
        XCTAssertLessThanOrEqual(text.height, line)
        XCTAssertLessThanOrEqual(text.width, 200)
    }

    /// Task 3293: a red card with a Fix, a Diagnosing… and a Make fixes row draws, and differs from
    /// the same card with its single health line.
    func testCardWithFixDiagnosingAndMakeFixesRows() {
        func problem(_ key: String, _ state: String) -> Mason_V1_ProjectProblem {
            .with { $0.kind = "red_base"; $0.key = key; $0.line = "Problem \(key)"; $0.open = "mason://landing"; $0.fixState = state; $0.diagnosisID = 5; $0.startedMs = 1 }
        }
        var rows = card("broken", active: true, level: "error")
        rows.health.problems = [problem("a", "none"), problem("b", "diagnosing"), problem("c", "ready")]
        let c = ProjectCardContent(rows, canAct: true)
        XCTAssertEqual(c.problems.count, 3)
        let withRows = render(dark: false, cards: [rows])
        let plain = render(dark: false, cards: [card("broken", active: true, level: "error")])
        XCTAssertNotNil(withRows)
        XCTAssertNotNil(plain)
        XCTAssertNotEqual(withRows, plain)
        XCTAssertNotNil(render(dark: true, cards: [rows]))
    }
}
