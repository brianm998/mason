// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// Task #3773: progress fills grow with motion and do nothing else with it. The values are read at
/// the start and the end, never in between; views are drawn offscreen.
@MainActor
final class ProgressMotionTests: XCTestCase {
    private let on = Motion(enabled: true)
    private let a = ProgressMotionContext(task: 1, step: "develop")

    func testAFillOnlyGrowsWithMotion() {
        let memory = ProgressMotionMemory()
        XCTAssertNil(memory.step(0.5, context: a, motion: on).grow, "the first value is shown at once")
        XCTAssertEqual(memory.step(0.7, context: a, motion: on).grow, on.normal)
        XCTAssertEqual(memory.step(0.7, context: a, motion: on).grow, on.normal, "asked again")
        XCTAssertNil(memory.step(0.1, context: a, motion: on).grow, "a new round")
        XCTAssertNil(memory.step(0.1, context: a, motion: on).grow, "asked again")
        XCTAssertNil(memory.step(0, context: a, motion: on).grow)
        XCTAssertEqual(memory.step(0.2, context: a, motion: on).grow, on.normal, "from empty")
    }

    func testAValueAboveZeroGrowsFromAnEmptyBar() {
        let memory = ProgressMotionMemory()
        XCTAssertNil(memory.step(0, context: a, motion: on).grow)
        XCTAssertEqual(memory.step(0.25, context: a, motion: on).grow, on.normal)
    }

    func testTheTintFadesOnlyOnAViewAlreadyShown() {
        let memory = ProgressMotionMemory()
        XCTAssertNil(memory.step(0.5, context: a, tint: .blue, motion: on).fade, "the first view")
        XCTAssertEqual(memory.step(0.5, context: a, tint: .orange, motion: on).fade, on.normal, "to amber")
        XCTAssertEqual(memory.step(0.5, context: a, tint: .blue, motion: on).fade, on.normal, "and back")
    }

    func testMotionOffOrReducedIsImmediate() {
        for motion in [Motion(), Motion(enabled: true, reduced: true)] {
            let memory = ProgressMotionMemory()
            _ = memory.step(0.1, context: a, tint: .blue, motion: motion)
            let step = memory.step(0.9, context: a, tint: .orange, motion: motion)
            XCTAssertNil(step.grow)
            XCTAssertNil(step.fade)
        }
    }

    func testAnotherTaskStepProjectOrConnectionIsShownAtOnce() {
        let others = [
            ProgressMotionContext(task: 2, step: "develop"),
            ProgressMotionContext(task: 1, step: "review"),
            ProgressMotionContext(task: 1, step: "develop", stamp: ProgressStamp(project: "web")),
            ProgressMotionContext(task: 1, step: "develop", stamp: ProgressStamp(welcome: 2)),
        ]
        for other in others {
            let memory = ProgressMotionMemory()
            _ = memory.step(0.1, context: a, motion: on)
            let step = memory.step(0.9, context: other, tint: .orange, motion: on)
            XCTAssertNil(step.grow, "\(other)")
            XCTAssertNil(step.fade, "\(other)")
            XCTAssertEqual(memory.step(1, context: other, tint: .orange, motion: on).grow, on.normal, "then it grows")
        }
    }

    func testTheStampFollowsTheViewThatCarriesTheCells() {
        let m = MonitorModel(preferences: MemoryPreferences())
        func welcome() {
            var s = Mason_V1_ServerMessage()
            s.welcome = .with { $0.protocol = 2; $0.owner = true }
            m.apply(s)
        }
        var sidebar = Mason_V1_ServerMessage()
        sidebar.view.view.sidebar = .with { $0.sections = [.with { $0.state = "developing"; $0.rows = [.with { $0.id = 1 }] }] }
        var detail = Mason_V1_ServerMessage()
        detail.view.view.taskDetail = .with { $0.row.id = 1 }
        welcome()
        m.apply(sidebar)
        m.apply(detail)
        // An entry made after the view has the same stamp as one made before it.
        let entry = m.progress.entry(1)
        let first = entry.stamp
        XCTAssertNotEqual(first, ProgressStamp())
        XCTAssertEqual(m.progress.detail.stamp, first)
        m.apply(sidebar)
        XCTAssertEqual(entry.stamp, first, "another view on the same connection")

        m.disconnected()
        welcome()
        XCTAssertEqual(entry.stamp, first, "not before the view arrives")
        // A hidden monitor holds the sidebar, and its stamp with it.
        m.visible = false
        m.apply(sidebar)
        XCTAssertEqual(entry.stamp, first)
        m.visible = true
        XCTAssertNotEqual(entry.stamp, first)
        m.apply(detail)
        XCTAssertEqual(m.progress.detail.stamp, entry.stamp)
    }

    /// The end state of a cell is what it drew before: full, part (lighter for a typical total) or empty.
    func testACellsEndStates() throws {
        func alpha(_ state: Mason_V1_CellState, _ fill: CellFill, x: Int) throws -> Double {
            let r = ImageRenderer(content: Cell(state: state, fill: fill, tint: .black)
                .frame(width: 20, height: 20)
                .environment(\.theme, Theme(dark: false, scale: 1))
                .environment(\.motion, on))
            r.scale = 1
            let rep = NSBitmapImageRep(cgImage: try XCTUnwrap(r.cgImage))
            return Double(rep.colorAt(x: x, y: 10)?.alphaComponent ?? -1)
        }
        XCTAssertEqual(try alpha(.filled, .outline, x: 15), 1, accuracy: 0.05)
        XCTAssertEqual(try alpha(.part, .proportional(0.5), x: 5), 1, accuracy: 0.05)
        XCTAssertEqual(try alpha(.part, .proportional(0.5), x: 15), 0, accuracy: 0.05)
        XCTAssertEqual(try alpha(.part, .typical(0.5), x: 5), 0.4, accuracy: 0.05)
        XCTAssertEqual(try alpha(.part, .outline, x: 5), 0, accuracy: 0.05)
    }
}
