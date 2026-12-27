// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import SwiftUI
import XCTest

@testable import MonitorCore
@testable import MonitorUI

/// Task #3775: banners and the sidebar slide in and out. Checked at the values and at the start
/// and end frames, not on a clock. Hosted offscreen in a window that is never ordered in.
@MainActor
final class ChromeMotionTests: XCTestCase {
    private let on = Motion(enabled: true)

    private func header(_ texts: [String]) -> HeaderView {
        var h = HeaderView()
        h.banners = texts.map { text in
            var b = Mason_V1_Banner()
            b.kind = "info"
            b.project = "p"
            // What the banner is about: the text may change under it.
            b.target = "mason://task/\(text.prefix(1))"
            b.text = text
            return b
        }
        return h
    }

    private func model(_ texts: [String] = []) -> MonitorModel {
        let m = MonitorModel(preferences: MemoryPreferences())
        m.connected = true
        m.header = header(texts)
        return m
    }

    func testTheBannerKeyFollowsRowsAndNotTheirText() {
        let m = model(["1 one"])
        let one = BannerMotionKey(m.notificationRows())
        XCTAssertEqual(one.ids.count, 1)
        m.header = header(["1 one, 59 s left"])
        XCTAssertEqual(BannerMotionKey(m.notificationRows()), one)
        m.header = header(["1 one", "2 two"])
        XCTAssertNotEqual(BannerMotionKey(m.notificationRows()), one)

        // The phone's one line changes its words with the count, and stays.
        let two = BannerMotionKey(phone: m.phoneNotificationSummary())
        m.header = header(["1 one"])
        XCTAssertEqual(BannerMotionKey(phone: m.phoneNotificationSummary()), two)
        m.header = header([])
        XCTAssertNotEqual(BannerMotionKey(phone: m.phoneNotificationSummary()), two)
    }

    func testOnlyAnArrivalOrADepartureAnimates() {
        let memory = BannerMotionMemory()
        func step(_ ids: [String], project: String = "", epoch: UInt64 = 1, motion: Motion = Motion(enabled: true)) -> Animation? {
            var key = BannerMotionKey([])
            key.ids = ids
            return memory.step(key, project: project, epoch: epoch, motion: motion)
        }
        XCTAssertNotNil(on.normal)
        XCTAssertNil(step(["a"]), "the first view")
        XCTAssertNil(step(["a"]), "nothing changed")
        XCTAssertEqual(step(["a", "b"]), on.normal, "arriving")
        XCTAssertEqual(step(["a", "b"]), on.normal, "asked twice")
        XCTAssertEqual(step(["b"]), on.normal, "leaving")
        XCTAssertNil(step(["c"], project: "web"), "another project")
        XCTAssertNil(step(["d"], project: "web", epoch: 2), "after a reconnect")
        XCTAssertNil(step([], project: "web", epoch: 2, motion: Motion()), "motion off")
        XCTAssertNil(step(["e"], project: "web", epoch: 2, motion: Motion(enabled: true, reduced: true)))
    }

    func testTheBannerEpochChangesWithTheFirstHeaderAfterAReconnectOrAProjectChange() {
        let m = MonitorModel(preferences: MemoryPreferences())
        m.scheduleResubscribe = { _ in }
        func welcome() {
            var s = Mason_V1_ServerMessage()
            s.welcome = .with { $0.protocol = 2; $0.owner = true }
            m.apply(s)
        }
        func push(_ status: String) {
            var s = Mason_V1_ServerMessage()
            s.view.view.header = .with { $0.status = status; $0.project = m.project }
            m.apply(s)
        }
        welcome()
        push("a")
        var last = m.bannerEpoch
        push("b")
        XCTAssertEqual(m.bannerEpoch, last, "an ordinary push")
        m.disconnected()
        welcome()
        push("c")
        XCTAssertNotEqual(m.bannerEpoch, last, "after a reconnect")
        last = m.bannerEpoch
        m.project = "star"
        push("d")
        XCTAssertNotEqual(m.bannerEpoch, last, "a project change")
        last = m.bannerEpoch
        m.visible = false
        push("e")
        XCTAssertEqual(m.bannerEpoch, last)
        m.visible = true
        XCTAssertNotEqual(m.bannerEpoch, last, "shown again")
    }

    private final class Frames {
        var seen: [String: CGRect] = [:]
    }

    private func settle(_ view: NSView) {
        for _ in 0..<3 {
            view.layoutSubtreeIfNeeded()
            if let rep = view.bitmapImageRepForCachingDisplay(in: view.bounds) { view.cacheDisplay(in: view.bounds, to: rep) }
            RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.1))
        }
    }

    /// The end frames with the sidebar shown, hidden and shown again, toggled by the command the
    /// menu and the shortcut send.
    private func check(motion: Motion, file: StaticString = #filePath, line: UInt = #line) {
        let m = model()
        let frames = Frames()
        let host = NSHostingView(rootView: RootView(model: m, onProbe: { frames.seen = $0 }).environment(\.motion, motion))
        let bounds = NSRect(x: 0, y: 0, width: 1200, height: 800)
        let window = NSWindow(contentRect: bounds, styleMask: [.titled], backing: .buffered, defer: true)
        window.isReleasedWhenClosed = false
        window.contentView = host
        defer { window.contentView = nil; window.close() }
        host.frame = bounds
        settle(host)
        guard let shownMain = frames.seen["main-pane"], let pane = frames.seen["sidebar-pane"] else {
            return XCTFail("missing frames: \(frames.seen.keys.sorted())", file: file, line: line)
        }
        XCTAssertEqual(shownMain.minX, pane.maxX + CGFloat(8), accuracy: 0.5, "beside the panel and its handle", file: file, line: line)

        WindowCommand.toggleSidebar.perform(on: m)
        settle(host)
        XCTAssertEqual(frames.seen["main-pane"]?.minX ?? -1, 0, accuracy: 0.5, "hidden", file: file, line: line)
        XCTAssertEqual(frames.seen["main-pane"]?.width ?? 0, bounds.width, accuracy: 0.5, file: file, line: line)

        WindowCommand.toggleSidebar.perform(on: m)
        settle(host)
        XCTAssertEqual(frames.seen["main-pane"]?.minX ?? -1, shownMain.minX, accuracy: 0.5, "shown again", file: file, line: line)
        XCTAssertEqual(frames.seen["sidebar-pane"]?.minX ?? -1, 0, accuracy: 0.5, file: file, line: line)
    }

    func testSidebarEndFramesWithMotionOffAndReduced() {
        check(motion: Motion())
        check(motion: Motion(enabled: true, reduced: true))
    }
}
