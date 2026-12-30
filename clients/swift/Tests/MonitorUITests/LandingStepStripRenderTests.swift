// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// #2660: a stuck batch's strip drawn offscreen (ImageRenderer; nothing on screen) at Mac and
/// iPhone widths, and Home's stuck row colour.
@MainActor
final class LandingStepStripRenderTests: XCTestCase {
    private let theme = Theme(dark: false, scale: 1)
    private let t0: UInt64 = 1_797_415_200_000

    private func stuck() -> Mason_V1_BatchLine {
        .with {
            $0.id = 9; $0.running = true; $0.severity = "stuck"; $0.stuckStep = "suites"
            $0.severityReason = "no progress in suites for 40 min"
            $0.steps = ["forming", "lint", "build", "suites", "fast", "ci", "promoting"].enumerated().map { i, n in
                .with { $0.id = n; $0.name = n; $0.round = 1
                    $0.state = i < 3 ? "done" : (i == 3 ? "current" : "pending")
                    if i <= 3 { $0.enteredMs = t0 + UInt64(i) * 1000 } }
            }
            $0.currentStep = .with {
                $0.id = "suites"; $0.name = "suites"; $0.index = 4; $0.total = 7; $0.enteredMs = t0 + 3000
                $0.waiting = "a node"; $0.detail = "cargo-workspace on GitHub"
                $0.progress = .with { $0.done = 2; $0.total = 5; $0.unit = "suite" }
            }
        }
    }

    private func render<V: View>(_ v: V, width: CGFloat) throws -> CGImage {
        let r = ImageRenderer(content: v.environment(\.theme, theme).frame(width: width))
        r.scale = 1
        return try XCTUnwrap(r.cgImage)
    }

    func testStripFitsAtMacAndPhoneWidths() throws {
        for (w, compact) in [(CGFloat(700), false), (CGFloat(320), false), (CGFloat(320), true)] {
            let cg = try render(LandingStepStripView(batch: stuck(), nowMs: t0 + 900_000, compact: compact), width: w)
            XCTAssertEqual(cg.width, Int(w))
            XCTAssertGreaterThan(cg.height, 20)
            XCTAssertLessThan(cg.height, 400)
        }
    }

    func testOldDaemonDrawsNothing() throws {
        var b = stuck(); b.steps = []; b.clearCurrentStep()
        let r = ImageRenderer(content: LandingStepStripView(batch: b).environment(\.theme, theme).frame(width: 320))
        r.scale = 1
        XCTAssertLessThanOrEqual(r.cgImage?.height ?? 0, 1)
    }

    func testHomeSummaryColourForStuckBatch() throws {
        var card = Mason_V1_ProjectLanding()
        card.project = "mason"; card.batches = [stuck()]
        card.items = [.with { $0.task = 1; $0.key = "#1"; $0.project = "mason"; $0.status = "in_batch"; $0.batch = 9 }]
        let preview = LandingPreview(cards: [card])
        let p = try XCTUnwrap(preview.projects.first)
        XCTAssertEqual(p.batches.map(\.severity), ["stuck"])
        XCTAssertEqual(p.batches.first?.reason, stuck().severityReason)
    }
}
