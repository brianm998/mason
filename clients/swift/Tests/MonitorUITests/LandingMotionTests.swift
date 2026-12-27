// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import SwiftUI
import XCTest

@testable import MonitorCore
@testable import MonitorUI

/// Task #3771: what moves on the Landing page. Checked at the values and in offscreen renders
/// (ImageRenderer; nothing on screen), never on a clock.
@MainActor
final class LandingMotionTests: XCTestCase {
    private let theme = Theme(dark: false, scale: 1)
    private let on = Motion(enabled: true)

    private func batch(_ id: UInt64, current: Int, stuck: Bool = false, members: [UInt64] = [1]) -> Mason_V1_BatchLine {
        .with {
            $0.id = id; $0.running = true
            if stuck { $0.severity = "stuck"; $0.stuckStep = ["forming", "lint", "build", "suites"][current] }
            $0.members = members.map { t in .with { $0.task = t } }
            $0.tasks = members
            $0.steps = ["forming", "lint", "build", "suites"].enumerated().map { i, n in
                .with { $0.id = n; $0.name = n; $0.round = 1
                    $0.state = i < current ? "done" : (i == current ? "current" : "pending") }
            }
        }
    }

    private func card(_ batches: [Mason_V1_BatchLine], planned: [UInt64] = [], queued: [UInt64] = []) -> Mason_V1_ProjectLanding {
        .with {
            $0.project = "mason"; $0.batches = batches
            if !planned.isEmpty { $0.planned = [.with { $0.ordinal = 1; $0.tasks = planned }] }
            $0.items = queued.enumerated().map { i, t in
                .with { $0.task = t; $0.status = "queued"; $0.position = UInt32(i) }
            }
        }
    }

    func testTheCardKeyFollowsIdsAndOrderNotText() {
        let start = card([batch(9, current: 1, members: [1, 2])], planned: [3], queued: [4, 5])
        var texts = start
        texts.batches[0].stateText = "another text"
        texts.batches[0].etaText = "lands ~07:25"
        texts.batches[0].lastProgressMs = 90_000
        texts.items[0].why = "behind 1 batch"
        XCTAssertEqual(LandingCardKey(texts), LandingCardKey(start))

        let reordered = card([batch(9, current: 1, members: [2, 1])], planned: [3], queued: [4, 5])
        XCTAssertNotEqual(LandingCardKey(reordered), LandingCardKey(start))
        XCTAssertGreaterThan(LandingCardKey(reordered).moved(from: LandingCardKey(start)), 0)

        // A batch that ends leaves only its own entries: the rest keep their ids.
        let two = card([batch(8, current: 1, members: [6]), batch(9, current: 1, members: [1])], queued: [4])
        let ended = card([batch(9, current: 1, members: [1])], queued: [4])
        XCTAssertEqual(LandingCardKey(ended).ids, LandingCardKey(two).ids.filter { !$0.hasPrefix("b:8") })

        // Between lists a task is another entry (it fades); in its own list it keeps its id.
        let moved = card([batch(9, current: 1, members: [1, 2, 4])], planned: [3], queued: [5])
        XCTAssertFalse(LandingCardKey(moved).ids.contains("q:4"))
        XCTAssertTrue(LandingCardKey(moved).ids.contains("b:9:t:4"))
        XCTAssertTrue(LandingCardKey(moved).ids.contains("q:5"))
    }

    func testTheFirstViewAReconnectAndMotionOffAreImmediate() {
        for motion in [on, Motion(), Motion(enabled: true, reduced: true)] {
            let memory = LandingMotionMemory<Int>()
            let step = { (key: Int, batch: UInt64, epoch: UInt64) in
                memory.step(key, batch: batch, epoch: epoch) { _ in motion.move }
            }
            XCTAssertNil(step(1, 9, 1), "the first value")
            XCTAssertEqual(step(2, 9, 1), motion.move)
            XCTAssertEqual(step(2, 9, 1), motion.move, "asked twice")
            XCTAssertNil(step(3, 9, 2), "after a reconnect")
            XCTAssertNil(step(4, 10, 2), "another batch")
            XCTAssertEqual(step(5, 10, 2), motion.move)
        }
        XCTAssertNotNil(on.move)
    }

    func testTheEpochChangesWithTheFirstLandingViewOfAConnection() {
        let m = MonitorModel(preferences: MemoryPreferences())
        let welcome = Mason_V1_ServerMessage.with { $0.welcome = .with { $0.protocol = 2 } }
        let view = Mason_V1_View.with { $0.landing = .init() }
        m.apply(welcome)
        m.apply(view)
        let first = m.landingEpoch
        m.apply(view)
        XCTAssertEqual(m.landingEpoch, first)
        m.apply(welcome)
        XCTAssertEqual(m.landingEpoch, first, "not before the view itself")
        m.apply(view)
        XCTAssertNotEqual(m.landingEpoch, first)
    }

    // MARK: one highlight per strip

    private func bitmap<V: View>(_ v: V) throws -> NSBitmapImageRep {
        let r = ImageRenderer(content: v.environment(\.theme, theme).frame(width: 700, alignment: .leading)
            .background(Color.white))
        r.scale = 1
        return NSBitmapImageRep(cgImage: try XCTUnwrap(r.cgImage))
    }

    private func rgb(_ b: NSBitmapImageRep, _ x: Int, _ y: Int) -> [Int] {
        guard let c = b.colorAt(x: x, y: y) else { return [0, 0, 0] }
        return [c.redComponent, c.greenComponent, c.blueComponent].map { Int(($0 * 255).rounded()) }
    }

    /// The boxes of the rows painted in `color` at highlight strength, one per band of rows.
    private func highlights(in b: NSBitmapImageRep, _ color: Color) throws -> [CGRect] {
        let swatch = try bitmap(Rectangle().fill(color.opacity(0.18)).frame(height: 4))
        let want = rgb(swatch, 2, 2)
        var out: [CGRect] = []
        var last = -2
        for y in 0..<b.pixelsHigh {
            let xs = (0..<b.pixelsWide).filter { x in zip(rgb(b, x, y), want).allSatisfy { abs($0 - $1) <= 2 } }
            guard xs.count >= 4, let lo = xs.first, let hi = xs.last else { continue }
            let row = CGRect(x: lo, y: y, width: hi - lo + 1, height: 1)
            if y == last + 1 { out[out.count - 1] = out[out.count - 1].union(row) } else { out.append(row) }
            last = y
        }
        return out
    }

    func testEachStripDrawsOneHighlightBehindItsCurrentStep() throws {
        let two = try bitmap(VStack(alignment: .leading, spacing: 20) {
            LandingStepStripView(batch: batch(1, current: 0))
            LandingStepStripView(batch: batch(2, current: 3))
        })
        let boxes = try highlights(in: two, theme.accent)
        XCTAssertEqual(boxes.count, 2, "\(boxes)")
        guard boxes.count == 2 else { return }
        for box in boxes {
            XCTAssertLessThan(box.width, 100, "the size of a chip, not of the row")
            XCTAssertLessThan(box.height, 30)
        }
        XCTAssertLessThan(boxes[0].minX, 2, "behind the first step")
        XCTAssertGreaterThan(boxes[1].minX, boxes[0].maxX + 50, "behind the last step")
    }

    func testAStuckStepKeepsTheAlertColour() throws {
        let b = try bitmap(LandingStepStripView(batch: batch(1, current: 2, stuck: true)))
        XCTAssertEqual(try highlights(in: b, theme.attention).count, 1)
        XCTAssertTrue(try highlights(in: b, theme.accent).isEmpty)
    }
}
