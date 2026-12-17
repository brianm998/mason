// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorCore
@testable import MonitorUI

/// Task #2084: after '<' (or '>') a page is scrolled where it was left. Hosted offscreen (a window
/// that is never ordered in); each step waits for a condition, never for a time.
@MainActor
final class BackKeepsScrollTests: XCTestCase {
    private var hostWindows: [NSWindow] = []

    override func tearDown() {
        for w in hostWindows { w.contentView = nil; w.close() }
        hostWindows = []
        super.tearDown()
    }

    func testOffsetChangesDoNotUpdateStoredHeight() {
        var stored: CGFloat = 0
        var writes = 0
        for offset: CGFloat in [0, 1, 25, 70, 30, 0] {
            let metrics = ScrollMetrics(offset: offset, height: 500.2)
            if let height = metrics.heightChange(from: stored) {
                stored = height
                writes += 1
            }
        }
        XCTAssertEqual(writes, 1)
        XCTAssertEqual(stored, 500)
        XCTAssertNil(ScrollMetrics(height: 499.8).heightChange(from: stored))
        XCTAssertEqual(ScrollMetrics(height: 500.6).heightChange(from: stored), 501)
    }

    private func model() -> MonitorModel {
        // Auto is the default card size (task #2990) and shrinks 120 cards to fit the pane; this test needs a tall page.
        let prefs = MemoryPreferences()
        prefs.setString("S", for: MonitorModel.taskCardKey(TaskCardGrid.homeView("developing")))
        prefs.setString("M", for: MonitorModel.taskCardKey(TaskCardGrid.sectionView("developing")))
        let m = MonitorModel(preferences: prefs)
        m.connected = true
        let rows: [TaskRow] = (1...120).map { i in
            .with {
                $0.id = UInt64(i)
                $0.key = "#\(i)"
                $0.title = "Task \(i)"
                $0.project = "web"
                $0.state = "developing"
            }
        }
        let stage = Mason_V1_SidebarSection.with {
            $0.state = "developing"
            $0.title = "Developing"
            $0.rows = rows
        }
        m.home = .with { $0.stages = [stage] }
        m.sidebar = .with { $0.sections = [stage] }
        m.settings = SettingsSnapshot()
        return m
    }

    private func host(_ m: MonitorModel) -> NSHostingView<AnyView> {
        let h = NSHostingView(rootView: AnyView(
            MainPane(model: m).environment(\.theme, Theme(dark: false, scale: 1))))
        h.frame = NSRect(x: 0, y: 0, width: 700, height: 300)
        let w = NSWindow(contentRect: h.frame, styleMask: [.titled], backing: .buffered, defer: true)
        w.isReleasedWhenClosed = false
        w.contentView = h
        hostWindows.append(w)
        return h
    }

    private func draw(_ h: NSView) {
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))
        h.layoutSubtreeIfNeeded()
        if let rep = h.bitmapImageRepForCachingDisplay(in: h.bounds) { h.cacheDisplay(in: h.bounds, to: rep) }
    }

    private func scroller(_ v: NSView) -> NSScrollView? {
        if let s = v as? NSScrollView { return s }
        for c in v.subviews { if let s = scroller(c) { return s } }
        return nil
    }

    private func offset(_ h: NSView) -> CGFloat { scroller(h)?.contentView.bounds.origin.y ?? -1 }

    /// Draw until `cond` holds (at most ~10 s of drawing, only as a bound).
    private func wait(_ h: NSView, _ m: MonitorModel, _ what: String, _ cond: () -> Bool) {
        for _ in 0..<200 {
            draw(h)
            if cond() { return }
        }
        XCTFail("never: \(what); offset \(offset(h)), doc \(scroller(h)?.documentView?.frame.height ?? -1), live \(m.liveScroll), restore \(m.history.restore), visit \(m.history.visit)")
    }

    private func scroll(_ h: NSView, _ m: MonitorModel, to y: CGFloat) {
        guard let s = scroller(h) else { return XCTFail("no scroll view") }
        s.contentView.scroll(to: NSPoint(x: 0, y: y))
        s.reflectScrolledClipView(s.contentView)
        draw(h)
        wait(h, m, "scrolled to \(y)") { abs(self.offset(h) - y) < 1 }
    }

    private func check(_ page: Page, at y: CGFloat) {
        let m = model()
        let h = host(m)
        m.go(.landing)
        m.go(page)
        wait(h, m, "\(page) is scrollable") {
            guard let s = self.scroller(h), let d = s.documentView else { return false }
            return d.frame.height > s.contentView.bounds.height + y + 1
        }
        wait(h, m, "\(page) settled at the top") { self.offset(h) < 1 }
        // Give the page's own restore (none on a fresh visit) time to finish before the owner scrolls.
        scroll(h, m, to: y)
        m.go(.landing)
        wait(h, m, "left \(page)") { m.page == .landing }
        m.goBack()
        wait(h, m, "\(page) back at \(y)") { abs(self.offset(h) - y) < 1 }
        m.go(.landing)
        m.goBack()
        wait(h, m, "\(page) again at \(y)") { abs(self.offset(h) - y) < 1 }
        // Back to the page before it (home or the landing page), then forward again.
        m.goBack()
        wait(h, m, "went back") { m.page != page }
        m.goForward()
        wait(h, m, "\(page) forward at \(y)") { m.page == page && abs(self.offset(h) - y) < 1 }
    }

    func testHomeKeepsItsPosition() { check(.home, at: 900) }
    func testSectionPageKeepsItsPosition() { check(.section("developing"), at: 700) }
    func testSettingsKeepsItsPosition() { check(.settings, at: 120) }
}
