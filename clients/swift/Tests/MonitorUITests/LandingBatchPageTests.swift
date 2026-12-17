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

    func testTappingBatchCardOpensBatchPage() {
        var line = Mason_V1_BatchLine()
        line.id = 42; line.running = true; line.tasks = [1]
        var card = Mason_V1_ProjectLanding()
        card.project = "mason"; card.batches = [line]
        card.items = [.with { $0.task = 1; $0.key = "#1"; $0.project = "mason"; $0.status = "in_batch"; $0.batch = 42 }]
        let preview = LandingPreview(cards: [card])
        XCTAssertEqual(preview.projects.first?.batchIds, [42])
        let model = MonitorModel()
        // The tap handlers call exactly this.
        model.go(.landingBatch(preview.projects[0].batchIds[0]))
        XCTAssertEqual(model.page, .landingBatch(42))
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
