// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// Task #3769: card grids slide to fill gaps. Views are hosted in a window that is never shown;
/// the tests read the animation each card is updated with, never a frame in between.
@MainActor
final class CardGridMotionTests: XCTestCase {
    private func rows(_ ids: [UInt64], title: String = "Task") -> [TaskRow] {
        ids.map { i in var r = TaskRow(); r.id = i; r.key = "#\(i)"; r.title = "\(title) \(i)"; return r }
    }

    func testKeyIsTheOrderedTaskIds() {
        let key = CardGridKey(rows([1, 2, 3]))
        XCTAssertEqual(key, CardGridKey(rows([1, 2, 3], title: "Renamed")))
        XCTAssertNotEqual(key, CardGridKey(rows([1, 3])))
        XCTAssertNotEqual(key, CardGridKey(rows([2, 1, 3])))
        XCTAssertEqual(CardGridKey(rows([2, 3])).moved(from: key), 2)
        XCTAssertEqual(CardGridKey(rows([1, 2, 3, 4])).moved(from: key), 0)
    }

    func testTheMemoryStandsStillForAFirstList() {
        let memory = CardGridMotionMemory()
        let motion = Motion(enabled: true)
        func step(_ ids: [UInt64], project: String = "", epoch: UInt64 = 1, loaded: Bool = true, motion m: Motion = motion) -> Animation? {
            memory.step(CardGridKey(rows(ids)), project: project, epoch: epoch, loaded: loaded, motion: m)
        }
        XCTAssertNil(step([], loaded: false))
        XCTAssertNil(step([1, 2]), "the first list")
        XCTAssertEqual(step([2]), motion.move)
        XCTAssertEqual(step([2]), motion.move, "asked again")
        XCTAssertNil(step([2, 3], epoch: 2), "after a reconnect")
        XCTAssertEqual(step([3], epoch: 2), motion.move)
        XCTAssertNil(step([4], project: "web", epoch: 2), "another project")
        XCTAssertNil(step([5], project: "web", epoch: 2, motion: Motion()), "motion off")
        XCTAssertNil(step([6], project: "web", epoch: 2, motion: Motion(enabled: true, reduced: true)))
        XCTAssertNil(step((0..<200).map { UInt64($0) }.reversed(), project: "web", epoch: 3))
        XCTAssertNil(step((0..<200).map { UInt64($0) }, project: "web", epoch: 3), "too many to move")
    }

    @Observable final class Input {
        var rows: [TaskRow] = []
        var width: CGFloat = 900
    }

    private final class Seen {
        var updates: [(animation: Animation?, size: TaskCardSize)] = []
    }

    private struct Host: View {
        let input: Input
        let model: MonitorModel
        let compact: Bool
        let motion: Motion
        let seen: Seen

        var body: some View {
            TaskCardGridView(rows: input.rows, model: model, view: "cards.section.queued", fallback: .m, compact: compact) { _, width, size in
                // The compact stack gives each card the list's width, so a resize redraws it.
                Color.gray.frame(width: width ?? size.box(zoom: 1).width, height: size.box(zoom: 1).height)
                    .transaction { t in seen.updates.append((t.animation, size)) }
            }
            .frame(width: input.width, alignment: .topLeading)
            .frame(width: 1000, height: 600, alignment: .topLeading)
            .environment(\.taskCardPageHeight, 500)
            .environment(\.theme, Theme(dark: false, scale: 1))
            .environment(\.motion, motion)
        }
    }

    private func settle(_ view: NSView) {
        for _ in 0..<4 {
            view.layoutSubtreeIfNeeded()
            RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.01))
        }
    }

    private func check(compact: Bool, motion: Motion, file: StaticString = #filePath, line: UInt = #line) {
        let input = Input()
        input.rows = rows([1, 2, 3])
        let seen = Seen()
        let host = NSHostingView(rootView: Host(input: input, model: MonitorModel(preferences: MemoryPreferences()), compact: compact,
                                                motion: motion, seen: seen))
        let bounds = CGRect(x: 0, y: 0, width: 1000, height: 600)
        let window = NSWindow(contentRect: bounds, styleMask: [.titled], backing: .buffered, defer: true)
        window.isReleasedWhenClosed = false
        window.contentView = host
        defer { window.contentView = nil; window.close() }
        host.frame = bounds
        settle(host)
        XCTAssertFalse(seen.updates.isEmpty, "cards were built", file: file, line: line)
        XCTAssertFalse(seen.updates.contains { $0.animation == motion.move && motion.move != nil }, "the first view", file: file, line: line)

        // A text change does not animate.
        seen.updates = []
        input.rows = rows([1, 2, 3], title: "Renamed")
        settle(host)
        XCTAssertTrue(seen.updates.allSatisfy { $0.animation == nil }, "text", file: file, line: line)

        // A removed row animates the rest, or with motion off changes at once.
        seen.updates = []
        input.rows = rows([2, 3])
        settle(host)
        XCTAssertFalse(seen.updates.isEmpty, file: file, line: line)
        XCTAssertEqual(seen.updates.contains { $0.animation != nil }, motion.move != nil, "removal", file: file, line: line)

        // A resize reflows at once.
        seen.updates = []
        input.width = 320
        settle(host)
        XCTAssertFalse(seen.updates.isEmpty, "the resize redrew the cards", file: file, line: line)
        XCTAssertTrue(seen.updates.allSatisfy { $0.animation == nil }, "resize", file: file, line: line)
    }

    func testGridAnimatesRowsAndNotAResize() {
        check(compact: false, motion: Motion(enabled: true))
        check(compact: false, motion: Motion())
    }

    func testCompactStackAnimatesRowsAndNotAResize() {
        check(compact: true, motion: Motion(enabled: true))
        check(compact: true, motion: Motion(enabled: true, reduced: true))
    }

    func testEpochsChangeWithTheFirstViewAfterAReconnect() {
        let m = MonitorModel(preferences: MemoryPreferences())
        func welcome() {
            var s = Mason_V1_ServerMessage()
            s.welcome = .with { $0.protocol = 2; $0.owner = true }
            m.apply(s)
        }
        var home = Mason_V1_ServerMessage()
        home.view.view.home = .with { $0.status = "Idle" }
        var sidebar = Mason_V1_ServerMessage()
        sidebar.view.view.sidebar = .with { $0.sections = [.with { $0.state = "queued" }] }
        welcome()
        m.apply(home)
        m.apply(sidebar)
        let first = (m.homeEpoch, m.sidebarEpoch)
        m.disconnected()
        welcome()
        XCTAssertEqual(m.homeEpoch, first.0, "not before the view arrives")
        XCTAssertEqual(m.sidebarEpoch, first.1)
        m.apply(home)
        XCTAssertNotEqual(m.homeEpoch, first.0)
        // A hidden monitor holds the sidebar: its epoch is published with it.
        m.visible = false
        m.apply(sidebar)
        XCTAssertEqual(m.sidebarEpoch, first.1)
        m.visible = true
        XCTAssertNotEqual(m.sidebarEpoch, first.1)
    }
}
