// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// #2988: the batch page's Steps section, drawn offscreen (ImageRenderer; nothing on screen), and
/// the route a click on a batch card takes.
@MainActor
final class LandingBatchPageTests: XCTestCase {
    private let theme = Theme(dark: false, scale: 1)
    private let t0: UInt64 = 1_797_415_200_000

    private func steps() -> [Mason_V1_BatchStep] {
        [
            .with { $0.id = "forming"; $0.name = "forming"; $0.state = "done"; $0.enteredMs = t0; $0.leftMs = t0 + 30_000; $0.round = 1 },
            .with { $0.id = "suites"; $0.name = "suites"; $0.state = "failed"; $0.enteredMs = t0 + 30_000; $0.leftMs = t0 + 90_000; $0.round = 1 },
            .with { $0.id = "fixing"; $0.name = "fixing (fix-forward)"; $0.state = "current"; $0.enteredMs = t0 + 90_000; $0.round = 1 },
        ]
    }

    func testBatchPageRendersStepsSection() throws {
        let view = LandingBatchStepsSection(steps: steps(), nowMs: t0 + 150_000).environment(\.theme, theme).frame(width: 520)
        let r = ImageRenderer(content: view)
        r.scale = 1
        let cg = try XCTUnwrap(r.cgImage)
        XCTAssertEqual(cg.width, 520)
        XCTAssertGreaterThan(cg.height, 60)
    }

    /// A batch with something for every section (#4281), with long text in it.
    private func fullBatch() -> Mason_V1_BatchDetail {
        var b = Mason_V1_BatchLine()
        b.id = 9; b.project = "a-project-with-a-long-name"; b.running = true; b.phase = "verifying"
        b.cardText = "Red in tests, finding the cause"; b.cardProgress = 0.4
        b.severity = "stuck"; b.severityReason = "no runner has picked up the run for a very long time now"
        b.etaText = "lands ~07:25 if green, +~40 min per red round"
        b.tasks = [1, 2]; b.parked = [2]; b.verifyRound = 2; b.roundLimit = 4; b.lastProgressMs = 120_000
        b.rankText = "running 1st of 2 · high priority"; b.priority = "high"; b.planNote = "#2 was picked without conflicts"
        b.suites = [.with { $0.name = "cargo-workspace"; $0.place = "GitHub"; $0.activity = "step 4 of 7 (cargo test)"; $0.done = 1212; $0.total = 3635 }]
        b.steps = steps()
        var d = Mason_V1_BatchDetail()
        d.found = true; d.batch = b; d.waitingOn = "a runner"; d.waitingMs = 240_000; d.steps = steps()
        d.members = (1...2).map { n in .with { $0.task = UInt64(n); $0.title = "A task with a rather long title that must wrap"; $0.standing = "verifying" } }
        d.redTests = [.with { $0.suite = "cargo"; $0.name = "daemon::landing::tests::a_very_long_test_name_that_goes_on_and_on" }]
        d.fixLive = .with { $0.kind = "repair session"; $0.turns = 3; $0.lastTool = "editing crates/daemon/src/landing/a/very/deep/path/to/a/file.rs" }
        d.fixResults = [.with { $0.outcome = "still red"; $0.files = ["crates/daemon/src/landing.rs"]; $0.summary = String(repeating: "Tried a fix. ", count: 20) }]
        d.rungs = [.with { $0.round = 1; $0.name = "bisect"; $0.members = [1, 2]; $0.verdict = "red" }]
        d.suiteRuns = [.with { $0.suite = "cargo"; $0.scope = "narrowed 420 of ~5,089" }]
        d.splits = [.with { $0.round = 1; $0.tasks = [1, 2]; $0.red = true; $0.parent = -1; $0.why = "lint failed" }]
        d.resolverRuns = [.with { $0.task = 1; $0.files = ["landing.rs"]; $0.outcome = "resolved"; $0.ms = 1000 }]
        d.note = "A closing note."; d.baseTip = String(repeating: "a", count: 40); d.head = String(repeating: "b", count: 40)
        return d
    }

    func testBatchPageDrawsWideAndNarrow() throws {
        let model = MonitorModel()
        let d = fullBatch()
        let margin = 2 * theme.spacingLarge
        func content(_ page: CGFloat, wide: Bool, compact: Bool) -> some View {
            LandingBatchContent(model: model, detail: d, width: page - margin, wide: wide, compact: compact)
                .environment(\.theme, theme)
        }
        func size(_ page: CGFloat, wide: Bool, compact: Bool) -> CGSize {
            NSHostingController(rootView: content(page, wide: wide, compact: compact))
                .sizeThatFits(in: CGSize(width: page - margin, height: 100_000))
        }
        for (page, compact) in [(CGFloat(1200), false), (CGFloat(375), true), (CGFloat(393), true)] {
            let wide = LandingPages.isWideBatchPage(width: Double(page), compact: compact)
            XCTAssertLessThanOrEqual(size(page, wide: wide, compact: compact).width, page - margin + 0.5, "at \(page)")
            let r = ImageRenderer(content: content(page, wide: wide, compact: compact))
            r.scale = 1
            XCTAssertNotNil(r.cgImage, "renders at \(page)")
        }
        // Side by side is shorter than the same page in one column.
        XCTAssertLessThan(size(1200, wide: true, compact: false).height, size(1200, wide: false, compact: false).height)
    }

    func testTappingBatchCardOpensBatchPage() {
        var line = Mason_V1_BatchLine()
        line.id = 42; line.running = true; line.tasks = [1]
        var card = Mason_V1_ProjectLanding()
        card.project = "mason"; card.batches = [line]
        card.items = [.with { $0.task = 1; $0.key = "#1"; $0.project = "mason"; $0.status = "in_batch"; $0.batch = 42 }]
        let preview = LandingPreview(cards: [card])
        XCTAssertEqual(preview.projects.first?.batches.map(\.id), [42])
        let model = MonitorModel()
        // Home's preview draws the same card.
        LandingBatchCard(model: model, card: preview.projects[0].batches[0]).open()
        XCTAssertEqual(model.page, .landingBatch(42))
        // The Landing page's card: double-click, Return, the menu, the accessibility action and a
        // tap all call this.
        let other = MonitorModel()
        LandingBatchCard(model: other, card: LandingCards.batchCard(line)).open()
        XCTAssertEqual(other.page, .landingBatch(42))
    }

    /// #4282: whatever the batch holds, its card on the Landing page is the same size.
    func testABatchCardStaysSmallWhateverTheBatchHolds() {
        func height(_ b: Mason_V1_BatchLine) -> CGFloat {
            var card = Mason_V1_ProjectLanding()
            card.project = "mason"; card.batches = [b]
            card.items = b.tasks.map { t in .with { $0.task = t; $0.project = "mason"; $0.status = "in_batch"; $0.batch = b.id } }
            let view = ProjectLandingCard(model: MonitorModel(), card: card).environment(\.theme, theme).frame(width: 320)
            return NSHostingController(rootView: view).sizeThatFits(in: CGSize(width: 320, height: 100_000)).height
        }
        var one = Mason_V1_BatchLine()
        one.id = 9; one.running = true; one.tasks = [1]; one.cardText = "Running tests"; one.cardProgress = 0.4
        var many = one
        many.tasks = Array(1...12)
        many.members = many.tasks.map { t in .with { $0.task = t; $0.standing = "verifying" } }
        many.suites = fullBatch().batch.suites
        many.steps = steps()
        many.planNote = "#2 was picked without conflicts"; many.etaText = "lands ~07:25 if green"
        many.priority = "high"; many.rankText = "running 1st of 2"
        many.ci = .with { $0.workflows = [.with { $0.workflow = "pr-gate"; $0.running = 2 }]; $0.url = "https://example.test/runs/1" }
        XCTAssertEqual(height(many), height(one))
    }
}

/// #2772: the red tests and suite runs sections, drawn offscreen.
@MainActor
final class LandingExplainSnapshotTests: XCTestCase {
    func testSectionsRender() throws {
        let theme = Theme(dark: false, scale: 1)
        let t: Mason_V1_RedTest = .with { $0.suite = "cargo"; $0.name = "a::b"; $0.rerun = "reproduced"; $0.base = "green"; $0.outcome = "parked"; $0.parkedTasks = [7]; $0.firstFailureLine = "assertion failed" }
        let run: Mason_V1_BatchSuiteRun = .with { $0.suite = "cargo"; $0.scope = "narrowed 420 of ~5,089"; $0.segments = [.with { $0.phase = "run"; $0.durationMs = 1000 }] }
        let view = VStack { LandingRedTestsSection(tests: [t]); LandingSuiteRunsSection(runs: [run]) }
            .environment(\.theme, theme).frame(width: 520)
        let r = ImageRenderer(content: view)
        r.scale = 1
        let cg = try XCTUnwrap(r.cgImage)
        XCTAssertGreaterThan(cg.height, 60)
    }
}
