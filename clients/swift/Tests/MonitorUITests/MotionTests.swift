// SPDX-License-Identifier: GPL-3.0-or-later

import MasonTokens
import SwiftUI
import XCTest

@testable import MonitorUI

/// Task #3760: the shared motion setup. Views are drawn offscreen (ImageRenderer).
@MainActor
final class MotionTests: XCTestCase {
    private final class Seen {
        var motion: Motion?
        var reduceMotion: Bool?
    }

    private struct Probe: View {
        let seen: Seen
        @Environment(\.motion) private var motion
        @Environment(\.accessibilityReduceMotion) private var reduceMotion

        var body: some View {
            seen.motion = motion
            seen.reduceMotion = reduceMotion
            return Color.clear.frame(width: 1, height: 1)
        }
    }

    private func render(_ view: some View) {
        _ = ImageRenderer(content: view).cgImage
    }

    private func animations(_ m: Motion) -> [Animation?] {
        [m.fast, m.normal, m.move, m.move(count: 1)]
    }

    func testDefaultEnvironmentHasNoAnimations() throws {
        let seen = Seen()
        render(Probe(seen: seen))
        let motion = try XCTUnwrap(seen.motion)
        XCTAssertEqual(motion, Motion())
        XCTAssertEqual(animations(motion), [nil, nil, nil, nil])
    }

    func testMotionEnabledFollowsReduceMotion() throws {
        let seen = Seen()
        render(Probe(seen: seen).motionEnabled())
        let motion = try XCTUnwrap(seen.motion)
        let reduceMotion = try XCTUnwrap(seen.reduceMotion)
        // The system setting cannot be written from a test: the modifier must pass it on.
        XCTAssertEqual(motion, Motion(enabled: true, reduced: reduceMotion))
    }

    func testEnabledHasTheTokenDurations() {
        let m = Motion(enabled: true)
        XCTAssertEqual(m.fast, .easeInOut(duration: Double(MasonTokens.motionFast) / 1000))
        XCTAssertEqual(m.normal, .easeInOut(duration: Double(MasonTokens.motionNormal) / 1000))
        XCTAssertEqual(m.move, .easeInOut(duration: Double(MasonTokens.motionMove) / 1000))
    }

    func testReducedHasNoAnimations() {
        XCTAssertEqual(animations(Motion(enabled: true, reduced: true)), [nil, nil, nil, nil])
    }

    func testMoveIsNilAboveTheLimit() {
        let m = Motion(enabled: true)
        XCTAssertEqual(Motion.moveLimit, 150)
        XCTAssertEqual(m.move(count: Motion.moveLimit), m.move)
        XCTAssertNil(m.move(count: Motion.moveLimit + 1))
    }

    func testRunCallsItsBodyOnce() {
        for m in [Motion(), Motion(enabled: true), Motion(enabled: true, reduced: true)] {
            var calls = 0
            var value = 0
            m.run(m.normal) {
                calls += 1
                value = 1
            }
            XCTAssertEqual(calls, 1, "\(m)")
            XCTAssertEqual(value, 1, "\(m)")
        }
    }
}
