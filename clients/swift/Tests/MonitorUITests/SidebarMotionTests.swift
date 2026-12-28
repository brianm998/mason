// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import SwiftUI
import XCTest

@testable import MonitorCore
@testable import MonitorUI

/// Task #3767: the task lists move when their entries do, and only then. Checked at the values,
/// not on a clock.
@MainActor
final class SidebarMotionTests: XCTestCase {
    private let on = Motion(enabled: true)

    private func section(_ state: String, _ ids: [UInt64]) -> SidebarSection {
        var sec = SidebarSection()
        sec.state = state
        sec.title = state
        sec.count = UInt32(ids.count)
        sec.rows = ids.map { id in
            var r = TaskRow()
            r.id = id
            r.key = "#\(id)"
            r.title = "task \(id)"
            r.state = state
            return r
        }
        return sec
    }

    private func sidebar(_ developing: [UInt64] = [1, 2, 3], _ waiting: [UInt64] = [4]) -> SidebarView {
        var v = SidebarView()
        v.sections = [section("developing", developing), section("waiting", waiting)]
        return v
    }

    private func model() -> MonitorModel {
        let m = MonitorModel(preferences: MemoryPreferences())
        m.sidebar = sidebar()
        for s in m.sidebar?.sections ?? [] where !m.isExpanded(s) { m.toggle(s) }
        return m
    }

    /// Both lists' inputs: the sidebar's and the iPhone's.
    private func inputs(_ m: MonitorModel, query: String = "", collapsed: Set<String> = []) -> [SidebarMotionInput] {
        [SidebarMotionInput(model: m, entries: m.sidebarEntries),
         SidebarMotionInput(model: m, query: query, collapsed: collapsed)]
    }

    func testTheKeyChangesOnAReorderAndAFoldButNotOnText() {
        let m = model()
        let start = inputs(m)
        m.sidebar?.sections[0].rows[0].title = "another title"
        XCTAssertEqual(inputs(m).map(\.ids), start.map(\.ids))
        m.sidebar = sidebar([2, 1, 3])
        let reordered = inputs(m)
        for (a, b) in zip(start, reordered) {
            XCTAssertNotEqual(a.ids, b.ids)
            XCTAssertEqual(Set(a.ids), Set(b.ids), "every row keeps its identity")
        }
        m.sidebar = sidebar([2, 3], [4, 1])
        for (a, b) in zip(start, inputs(m)) { XCTAssertEqual(Set(a.ids), Set(b.ids), "also across sections") }
        m.toggle(m.sidebar!.sections[0])
        let folded = inputs(m, collapsed: ["developing"])
        for f in folded {
            XCTAssertFalse(f.ids.contains("r:2"))
            XCTAssertEqual(f.open["developing"], false)
        }
    }

    func testReorderMovesFoldUsesNormalAndOffIsImmediate() {
        for motion in [on, Motion(), Motion(enabled: true, reduced: true)] {
            for phone in [0, 1] {
                let m = model()
                let memory = SidebarMotionMemory()
                XCTAssertNil(memory.step(inputs(m)[phone], motion: motion), "the first view")
                m.sidebar = sidebar([2, 1, 3])
                XCTAssertEqual(memory.step(inputs(m)[phone], motion: motion), motion.move)
                XCTAssertEqual(memory.step(inputs(m)[phone], motion: motion), motion.move, "asked twice")
                m.toggle(m.sidebar!.sections[0])
                let folded = inputs(m, collapsed: ["developing"])[phone]
                XCTAssertEqual(memory.step(folded, motion: motion), motion.normal)
            }
        }
        XCTAssertNotNil(on.normal)
    }

    func testATileScrollIsSmoothOnlyForAClickWithMotion() {
        let click = SidebarScroll(motion: on, appeared: false, unfolds: false)
        XCTAssertEqual(click.animation, on.normal)
        XCTAssertNotNil(click.animation)
        XCTAssertEqual(click.delayMs, 0)
        XCTAssertGreaterThan(SidebarScroll(motion: on, appeared: false, unfolds: true).delayMs, 0, "after the unfold")
        for motion in [Motion(), Motion(enabled: true, reduced: true), on] {
            for unfolds in [false, true] {
                // The panel was hidden, or motion is off or reduced: at once.
                let now = SidebarScroll(motion: motion, appeared: motion == on, unfolds: unfolds)
                XCTAssertNil(now.animation)
                XCTAssertEqual(now.delayMs, 0)
            }
        }
        let m = model()
        m.reveal(state: "developing")
        XCTAssertFalse(m.scrollTargetUnfolds, "already open")
        m.toggle(m.sidebar!.sections[0])
        m.reveal(state: "developing")
        XCTAssertTrue(m.scrollTargetUnfolds)
    }

    func testSearchDoesNotAnimate() {
        let m = model()
        let memory = SidebarMotionMemory()
        let phone = SidebarMotionMemory()
        _ = memory.step(inputs(m)[0], motion: on)
        _ = phone.step(inputs(m)[1], motion: on)
        for text in ["task 2", "task", ""] {
            m.search.text = text
            XCTAssertNil(memory.step(inputs(m)[0], motion: on), "typed \(text)")
            XCTAssertNil(phone.step(inputs(m, query: text)[1], motion: on), "typed \(text)")
        }
        m.search.text = "task"
        _ = memory.step(inputs(m)[0], motion: on)
        m.sidebar = sidebar([3, 2, 1])
        XCTAssertNil(memory.step(inputs(m)[0], motion: on), "a push while searching")
    }

    func testOnlyOrdinaryPushesAnimate() {
        let m = model()
        m.sidebar = nil
        var deferred: [@MainActor () -> Void] = []
        m.scheduleResubscribe = { deferred.append($0) }
        func welcome() {
            var s = Mason_V1_ServerMessage()
            s.welcome = .with { $0.protocol = 2; $0.owner = true }
            m.apply(s)
        }
        func push(_ v: SidebarView) {
            var s = Mason_V1_ServerMessage()
            s.view.view.sidebar = v
            m.apply(s)
        }
        let memory = SidebarMotionMemory()
        func step() -> Animation? { memory.step(inputs(m)[0], motion: on) }
        welcome()
        _ = step()
        push(sidebar())
        XCTAssertNil(step(), "the first sidebar")
        push(sidebar([2, 1, 3]))
        XCTAssertEqual(step(), on.move)
        m.disconnected()
        welcome()
        push(sidebar([3, 2, 1]))
        XCTAssertNil(step(), "the first sidebar after a reconnect")
        push(sidebar([1, 2, 3]))
        XCTAssertEqual(step(), on.move)
        m.visible = false
        push(sidebar([2, 3, 1]))
        m.visible = true
        XCTAssertNil(step(), "showing a hidden window")
        push(sidebar([1, 2, 3]))
        XCTAssertEqual(step(), on.move)
        m.project = "star"
        XCTAssertNil(step(), "a project change")
        push(sidebar([3, 1, 2]))
        XCTAssertNil(step(), "the other project's first sidebar")
    }

    func testReleaseTrainsLeaveTheCardGridsEpochAlone() {
        let m = model()
        m.scheduleResubscribe = { _ in }
        func trains(_ name: String) {
            var s = Mason_V1_ServerMessage()
            s.view.view.releases.trains = [.with { $0.name = name }]
            m.apply(s)
        }
        let start = (m.sidebarListEpoch, m.sidebarEpoch)
        trains("a")
        let first = m.sidebarListEpoch
        XCTAssertNotEqual(first, start.0, "the first trains")
        trains("b")
        XCTAssertEqual(m.sidebarListEpoch, first, "an ordinary push")
        m.visible = false
        trains("c")
        XCTAssertNotEqual(m.sidebarListEpoch, first, "while hidden")
        XCTAssertEqual(m.sidebarEpoch, start.1)
    }

    func testMovedCountsReorderedEntriesAndTooManyPlaceAtOnce() {
        XCTAssertEqual(SidebarMotionMemory.moved(from: ["a", "b", "c"], to: ["x", "a", "b", "c"]), 0)
        XCTAssertEqual(SidebarMotionMemory.moved(from: ["a", "b", "c"], to: ["c", "a", "b"]), 1)
        let ids = (0...(Motion.moveLimit + 1)).map { "r:\($0)" }
        var input = SidebarMotionInput(ids: ids, open: [:], search: "", searching: false, project: "", epoch: 0)
        let memory = SidebarMotionMemory()
        _ = memory.step(input, motion: on)
        input.ids.reverse()
        XCTAssertNil(memory.step(input, motion: on))
    }
}
