// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// #2754: the Landing and Landed pages scroll vertically themselves wherever they are shown. Drawn
/// in an offscreen window (never ordered front); the scroll views are found in the AppKit tree.
@MainActor
final class LandingScrollTests: XCTestCase {
    private var windows: [NSWindow] = []
    override func tearDown() { windows.removeAll() }

    private func model(cards: Int = 12, note: String = "") -> MonitorModel {
        let m = MonitorModel()
        m.connected = true
        var l = LandingView()
        l.note = note
        l.cards = (1...cards).map { n in
            var c = Mason_V1_ProjectLanding()
            c.project = "project-\(n)"
            var i = Mason_V1_TaskLanding()
            i.task = UInt64(n); i.key = "#\(n)"; i.title = "Task \(n) with a rather long title that must wrap onto lines"
            i.project = c.project; i.status = "queued"; i.position = UInt32(n); i.why = "behind 1 batch"
            c.items = [i]
            return c
        }
        m.landing = l
        var lv = LandedView()
        lv.columns = (1...cards).map { n in
            var c = Mason_V1_LandedCard()
            c.id = UInt64(n); c.key = "T-\(n)"; c.title = "Landed task \(n) with a long title"; c.landedMs = 1_000_000; c.priority = "normal"
            var g = Mason_V1_LandedGroup(); g.release = "v1.\(n)"; g.cards = [c]
            var col = Mason_V1_LandedColumn(); col.project = "col-\(n)"; col.groups = [g]
            return col
        }
        m.landed = lv
        return m
    }

    private func host<V: View>(_ v: V, _ size: CGSize) -> NSHostingView<AnyView> {
        let h = NSHostingView(rootView: AnyView(v.environment(\.theme, Theme(dark: false, scale: 1))))
        h.frame = NSRect(origin: .zero, size: size)
        let w = NSWindow(contentRect: h.frame, styleMask: [.titled], backing: .buffered, defer: true)
        w.isReleasedWhenClosed = false
        w.contentView = h
        windows.append(w)
        for _ in 0..<5 {
            RunLoop.main.run(until: Date().addingTimeInterval(0.05))
            h.layoutSubtreeIfNeeded()
        }
        return h
    }

    private func scrollers(_ v: NSView) -> [NSScrollView] {
        ((v as? NSScrollView).map { [$0] } ?? []) + v.subviews.flatMap { scrollers($0) }
    }

    /// The outermost scroll view holds more than the frame shows: the last card is reachable.
    private func assertScrolls(_ h: NSView, _ what: String, file: StaticString = #filePath, line: UInt = #line) {
        let all = scrollers(h)
        guard let s = all.first, let d = s.documentView else { return XCTFail("\(what): no scroll view", file: file, line: line) }
        XCTAssertGreaterThan(d.frame.height, s.contentView.bounds.height + 1, "\(what): content taller than the frame", file: file, line: line)
    }

    private let phone = CGSize(width: 390, height: 844)

    func testPhoneLandingScrolls() {
        let m = model()
        assertScrolls(host(PhoneDetailScreen(model: m, page: .landing), phone), "landing")
    }

    func testPhoneLandedScrolls() {
        let m = model()
        assertScrolls(host(PhoneDetailScreen(model: m, page: .landed), phone), "landed")
    }

    func testWideLandingWithLongNoteScrolls() {
        let m = model(cards: 1, note: String(repeating: "A long note line that wraps. ", count: 120))
        m.go(.landing)
        let h = host(MainPane(model: m), CGSize(width: 700, height: 400))
        assertScrolls(h, "wide landing")
    }

    func testLandingTabHasOneVerticalScroll() {
        let m = model()
        m.phoneTabs.selected = .landing
        let h = host(PhoneTabRoot(model: m, windowHeight: 844, setHeight: { _ in }, openAttention: {}, add: {}, improve: {}), phone)
        XCTAssertEqual(scrollers(h).count, 1, "one scroll view holds Landing and Landed")
        assertScrolls(h, "landing tab")
    }
}
