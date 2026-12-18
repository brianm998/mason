// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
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
    }
}
