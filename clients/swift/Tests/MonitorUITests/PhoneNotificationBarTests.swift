// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
@testable import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// s2823: the phone's compact notification bar and its full list. Offscreen only: no window.
@MainActor
final class PhoneNotificationBarTests: XCTestCase {
    private func model(rows: Int, text: (Int) -> String = { "Notification number \($0)" }) -> MonitorModel {
        let m = MonitorModel(preferences: MemoryPreferences())
        m.connected = true
        var h = HeaderView()
        h.banners = (0..<rows).map { i in
            var b = Mason_V1_Banner()
            b.kind = "info"
            b.project = "p"
            b.text = text(i)
            b.detail = "More about \(i)"
            return b
        }
        m.header = h
        return m
    }

    private func fitting<V: View>(_ v: V, width: CGFloat) -> CGSize {
        let host = NSHostingView(rootView: AnyView(v.environment(\.theme, Theme(dark: false, scale: 1))))
        host.frame = CGRect(x: 0, y: 0, width: width, height: 2000)
        for _ in 0..<3 {
            host.layoutSubtreeIfNeeded()
            RunLoop.main.run(until: Date().addingTimeInterval(0.02))
        }
        return host.fittingSize
    }

    private let widths: [CGFloat] = [375, 393, 852]

    func testNoRowsDrawsNothing() {
        for w in widths {
            XCTAssertEqual(fitting(PhoneNotificationBar(model: model(rows: 0)), width: w).height, 0, accuracy: 1)
        }
    }

    func testOneLongRowIsOneShortLine() {
        let long = String(repeating: "A very long notification title ", count: 8)
        for w in widths {
            let size = fitting(PhoneNotificationBar(model: model(rows: 1, text: { _ in long })), width: w)
            XCTAssertGreaterThan(size.height, 0)
            XCTAssertLessThanOrEqual(size.height, 48, "one line at width \(w)")
        }
    }

    func testFiveRowsAreStillOneLine() {
        let m = model(rows: 5)
        XCTAssertEqual(m.phoneNotificationSummary().label, "5 notifications")
        for w in widths {
            let size = fitting(PhoneNotificationBar(model: m), width: w)
            XCTAssertGreaterThan(size.height, 0)
            XCTAssertLessThanOrEqual(size.height, 48)
        }
    }

    func testFullListShowsEveryRowWithoutCapOrHandle() {
        let m = model(rows: 5)
        var probed: [String: CGRect] = [:]
        let host = NSHostingView(rootView: AnyView(
            BannersView(model: m, windowHeight: 2000, onProbe: { probed = $0 }, fullList: true)
                .environment(\.theme, Theme(dark: false, scale: 1))))
        host.frame = CGRect(x: 0, y: 0, width: 393, height: 2000)
        for _ in 0..<5 {
            host.layoutSubtreeIfNeeded()
            RunLoop.main.run(until: Date().addingTimeInterval(0.02))
        }
        XCTAssertFalse(probed.keys.contains("notifications-resize"))
        XCTAssertFalse(probed.keys.contains("notifications-scroll"))
        for r in m.notificationRows() {
            XCTAssertNotNil(probed["dismiss:\(r.key)"], "dismiss for \(r.key)")
            XCTAssertNotNil(probed["details:\(r.key)"], "details for \(r.key)")
        }
    }
}
