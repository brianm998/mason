// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import SwiftUI
import XCTest

@testable import MonitorCore
@testable import MonitorUI

/// The "Test groups" section and the warning-yellow states, drawn offscreen (a hosting view that is
/// never put in a window; nothing appears on screen). Set `MASON_SHOT_DIR` to keep the pictures.
@MainActor
final class TestGroupsRenderTests: XCTestCase {
    private static let answer = ##"{"project":"web","test_groups":{"groups":[{"name":"fast","up_to_s":1.0,"steps":["develop","testing","nightly"],"on_red":"red"},{"name":"medium","up_to_s":20.0,"steps":["testing","nightly"],"on_red":"red"},{"name":"slow","up_to_s":null,"steps":["nightly"],"on_red":"warn"}],"summary":{"times":[{"group":"fast","suite":"cargo-workspace","tests":2900,"total_ms":900000,"wall_ms":113000},{"group":"medium","suite":"cargo-workspace","tests":412,"total_ms":2000000,"wall_ms":250000},{"group":"slow","suite":"exit-scripts","tests":1,"total_ms":45000,"wall_ms":45000}],"unmeasured":17}},"catalogue":{"caller":{"owner":true,"paired":false},"sections":[]}}"##

    private func model(_ json: String, owner: Bool = true) -> MonitorModel {
        let m = MonitorModel()
        m.project = "web"
        m.isOwner = owner
        m.settings = SettingsSnapshot(json: json)
        return m
    }

    private func shot(_ name: String, width: CGFloat, dark: Bool, _ view: some View) throws {
        let theme = Theme(dark: dark, scale: 1)
        let root = view.environment(\.theme, theme).environment(\.colorScheme, dark ? .dark : .light)
            .padding(theme.spacing).frame(width: width, alignment: .topLeading)
            .fixedSize(horizontal: false, vertical: true).background(theme.background).foregroundStyle(theme.text)
        let host = NSHostingView(rootView: root)
        host.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
        host.frame = NSRect(x: 0, y: 0, width: width, height: 10)
        host.layoutSubtreeIfNeeded()
        host.frame.size.height = host.fittingSize.height
        host.layoutSubtreeIfNeeded()
        XCTAssertLessThanOrEqual(host.fittingSize.width, width + 0.5, "\(name) is wider than \(width)")
        let rep = try XCTUnwrap(host.bitmapImageRepForCachingDisplay(in: host.bounds))
        host.cacheDisplay(in: host.bounds, to: rep)
        let png = try XCTUnwrap(rep.representation(using: .png, properties: [:]))
        if let dir = ProcessInfo.processInfo.environment["MASON_SHOT_DIR"] {
            try png.write(to: URL(fileURLWithPath: dir).appendingPathComponent("swift-\(name)-\(Int(width))-\(dark ? "dark" : "light").png"))
        }
    }

    func testTheSectionFitsNarrowAndWideInLightAndDark() throws {
        for dark in [false, true] {
            for width: CGFloat in [360, 700] {
                let saved = model(Self.answer)
                try shot("groups", width: width, dark: dark, TestGroupsSection(model: saved, snapshot: saved.settings!))
                let none = model(##"{"project":"web","test_groups":null}"##)
                try shot("no-groups", width: width, dark: dark, TestGroupsSection(model: none, snapshot: none.settings!))
                let draft = model(Self.answer)
                draft.editTestGroups { $0.rows[0].upTo = "30"; $0.rows[1].name = "Medium"; $0.rows[1].warnOnly = true }
                draft.testGroupsError = "test group `medium` is not in `nightly`: nightly must cover every group, so every test runs at least once a night"
                try shot("draft-errors", width: width, dark: dark, TestGroupsSection(model: draft, snapshot: draft.settings!))
                let landing = model(Self.answer.replacingOccurrences(of: ##""testing","nightly""##, with: ##""testing","landing","nightly""##))
                try shot("landing", width: width, dark: dark, TestGroupsSection(model: landing, snapshot: landing.settings!))
                let viewer = model(Self.answer, owner: false)
                try shot("viewer", width: width, dark: dark, TestGroupsSection(model: viewer, snapshot: viewer.settings!))
            }
        }
    }

    func testAWarningDrawsInYellowWithWords() throws {
        var card = Mason_V1_ProjectCard()
        card.project = "web"; card.active = true
        card.ci = .with {
            $0.state = "warn"; $0.sha = "0374173abcdef"; $0.url = "https://example.test/run"
            $0.fullState = "warn"; $0.fullSha = "a1ad6d7abcdef"
        }
        var t = Mason_V1_RedTest()
        t.suite = "cargo-workspace"; t.name = "slow::takes_an_hour"; t.outcome = "warned"; t.rerun = "reproduced"; t.base = "green"
        var real = t
        real.name = "fast::adds"; real.outcome = "parked"; real.parkedTasks = [12]
        var run = Mason_V1_BatchSuiteRun()
        run.suite = "cargo-workspace"; run.round = "1"; run.result = "warned"
        let step = Mason_V1_BatchStep.with { $0.id = "suites"; $0.name = "suites"; $0.state = "done"; $0.enteredMs = 1; $0.leftMs = 60_000; $0.outcome = "warned" }
        for dark in [false, true] {
            let m = model(Self.answer)
            try shot("warning", width: 360, dark: dark, VStack(alignment: .leading, spacing: 8) {
                ProjectCardView(model: m, content: ProjectCardContent(card, canAct: true), card: card)
                LandingBatchStepsSection(steps: [step])
                LandingRedTestsSection(tests: [t, real])
                LandingSuiteRunsSection(runs: [run])
            })
        }
    }
}
