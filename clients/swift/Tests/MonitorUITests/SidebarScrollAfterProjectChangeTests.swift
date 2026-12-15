// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorCore
@testable import MonitorUI

/// Task #926: after a project change the sidebar starts at the top and can still be scrolled to its
/// last entry. Hosted offscreen (a window that is never ordered in); no timing assertions.
@MainActor
final class SidebarScrollAfterProjectChangeTests: XCTestCase {
    private func section(_ state: String, _ title: String, from: UInt64, count: Int) -> SidebarSection {
        var sec = SidebarSection()
        sec.state = state
        sec.title = title
        sec.count = UInt32(count)
        for id in from..<(from + UInt64(count)) {
            var r = TaskRow()
            r.id = id
            r.key = "#\(id)"
            r.title = "task \(id)"
            r.project = "web"
            r.state = state
            if id % 7 == 0 {
                r.title = "a long task title that has to wrap onto a second line in a narrow sidebar \(id)"
                r.issue = id
                r.proposal = "proposal \(id)"
                r.blockers = [1, 2]
            }
            sec.rows.append(r)
        }
        return sec
    }

    private func sidebar(project: String, landed: Int, changed: Bool = false) -> SidebarView {
        var sb = SidebarView()
        sb.project = project
        sb.sections = [
            section("developing", "Developing", from: 1, count: 38),
            section("landed", "Landed", from: 1000, count: landed),
            section("canceled", "Canceled", from: 5000, count: 68),
        ]
        if changed { sb.sections[0].rows[0].title = "changed" }
        return sb
    }

    private func viewWith(_ sb: SidebarView) -> Mason_V1_View {
        var v = Mason_V1_View()
        v.sidebar = sb
        return v
    }

    private var hostWindows: [NSWindow] = []

    /// Release the hosted views so no sidebar keeps running after the test (other suites render pixels).
    override func tearDown() {
        for w in hostWindows { w.contentView = nil; w.close() }
        hostWindows = []
        SidebarPane.realisedLinks = []
        super.tearDown()
    }

    private func host(_ m: MonitorModel) -> NSHostingView<AnyView> {
        let h = NSHostingView(rootView: AnyView(
            SidebarPane(model: m, width: 360).environment(\.theme, Theme(dark: false, scale: 1))))
        h.frame = NSRect(x: 0, y: 0, width: 360, height: 600)
        let w = NSWindow(contentRect: h.frame, styleMask: [.titled], backing: .buffered, defer: true)
        w.isReleasedWhenClosed = false
        w.contentView = h
        hostWindows.append(w)
        draw(h)
        return h
    }

    private func draw(_ h: NSView) {
        RunLoop.main.run(until: Date().addingTimeInterval(0.1))
        h.layoutSubtreeIfNeeded()
        if let rep = h.bitmapImageRepForCachingDisplay(in: h.bounds) { h.cacheDisplay(in: h.bounds, to: rep) }
    }

    private func scroller(_ v: NSView) -> NSScrollView? {
        if let s = v as? NSScrollView { return s }
        for c in v.subviews { if let s = scroller(c) { return s } }
        return nil
    }

    private func maxOffset(_ s: NSScrollView) -> CGFloat {
        max(0, (s.documentView?.frame.height ?? 0) - s.contentView.bounds.height)
    }

    /// Most passes a jump to the end may take; only a hang guard, no test depends on the count.
    private let passCap = 40
    private var lastPasses = 0

    /// Jump to the end, draw, and repeat until "Settings" is realised and the extent is the same as
    /// after the previous pass (the lazy stack's estimates have settled).
    private func scrollThrough(_ h: NSView) {
        guard let s = scroller(h) else { return XCTFail("no scroll view") }
        var previous: (CGFloat, CGFloat)?
        var extent: (CGFloat, CGFloat) = (0, 0)
        lastPasses = 0
        while lastPasses < passCap {
            lastPasses += 1
            // A pass that left the extent unchanged without realising the last entry first steps
            // back one viewport, so the lazy stack sees the end come into view.
            if previous != nil, !SidebarPane.realisedLinks.contains("Settings") {
                s.contentView.scroll(to: NSPoint(x: 0, y: max(0, maxOffset(s) - s.contentView.bounds.height)))
                s.reflectScrolledClipView(s.contentView)
                draw(h)
            }
            // A jump of many screens at once leaves the lazy stack without realised rows (seen in
            // CI), so each pass moves at most eight clip heights towards the end.
            let y = min(s.contentView.bounds.origin.y + 8 * s.contentView.bounds.height, maxOffset(s))
            s.contentView.scroll(to: NSPoint(x: 0, y: y))
            s.reflectScrolledClipView(s.contentView)
            draw(h)
            extent = (s.documentView?.frame.height ?? 0, maxOffset(s))
            if SidebarPane.realisedLinks.contains("Settings"), let p = previous, p == extent { return }
            previous = extent
        }
        XCTFail("the extent did not settle in \(passCap) passes; last document height \(extent.0), max offset \(extent.1), links \(SidebarPane.realisedLinks.sorted())")
    }

    private func model() -> MonitorModel {
        let m = MonitorModel()
        m.connected = true
        m.sidebar = sidebar(project: "", landed: 411)
        for s in m.sidebar?.sections ?? [] { if !m.isExpanded(s) { m.toggle(s) } }
        return m
    }

    func testListReachesItsEndAfterAProjectChange() {
        let m = model()
        let h = host(m)
        scrollThrough(h)
        guard let s = scroller(h) else { return XCTFail("no scroll view") }
        XCTAssertGreaterThan(s.contentView.bounds.origin.y, 0)

        m.project = "other"
        draw(h)
        m.apply(viewWith(sidebar(project: "other", landed: 300)))
        draw(h)
        guard let s2 = scroller(h) else { return XCTFail("no scroll view after the change") }
        XCTAssertLessThanOrEqual(s2.contentView.bounds.origin.y, 1, "at the top after the project change")

        m.apply(viewWith(sidebar(project: "other", landed: 300, changed: true)))
        draw(h)

        SidebarPane.realisedLinks = []
        scrollThrough(h)
        XCTAssertTrue(SidebarPane.realisedLinks.contains("Settings"), "last entry realised")
        guard let doc = s2.documentView else { return XCTFail("no document view") }
        XCTAssertGreaterThanOrEqual(s2.contentView.bounds.origin.y, maxOffset(s2) - 1, "scrolled to the end")
        XCTAssertGreaterThanOrEqual(doc.frame.height, s2.contentView.bounds.height)
        XCTAssertGreaterThan(doc.frame.height, 300 * 20, "document covers the content")
    }

    func testEndOfListIsReachedInFewPasses() {
        let h = host(model())
        scrollThrough(h)
        XCTAssertLessThan(lastPasses, passCap, "the extent settled before the cap")
        XCTAssertTrue(SidebarPane.realisedLinks.contains("Settings"))
    }

    func testScrollTargetStillWorksAfterAProjectChange() {
        let m = model()
        let h = host(m)
        m.project = "other"
        draw(h)
        m.apply(viewWith(sidebar(project: "other", landed: 300)))
        for sec in m.sidebar?.sections ?? [] { if !m.isExpanded(sec) { m.toggle(sec) } }
        draw(h)
        SectionHeader.realised = []
        m.scrollTarget = "landed"
        for _ in 0..<10 where !SectionHeader.realised.contains("landed") { draw(h) }
        XCTAssertTrue(SectionHeader.realised.contains("landed"))
        XCTAssertNil(m.scrollTarget)
    }
}
