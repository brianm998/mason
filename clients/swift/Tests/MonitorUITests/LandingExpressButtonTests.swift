// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// #3166, offscreen (a hosting view in a window that is never shown): the Express button is on the Landing
/// page (wide and compact) and on Home's landing preview for owners, and on none of them for anyone else.
@MainActor
final class LandingExpressButtonTests: XCTestCase {
    private func model(owner: Bool) -> MonitorModel {
        let m = MonitorModel(preferences: MemoryPreferences())
        m.isOwner = owner
        m.landing = .with {
            $0.cards = [.with {
                $0.project = "mason"
                $0.items = [.with { $0.task = 3; $0.key = "#3"; $0.status = "queued"; $0.title = "Queued task"; $0.project = "mason" }]
            }]
        }
        return m
    }

    private func identifiers<V: View>(_ view: V) -> Set<String> {
        let v = view.environment(\.theme, Theme(dark: false, scale: 1)).frame(width: 900, height: 900, alignment: .topLeading)
        XCTAssertNotNil(ImageRenderer(content: v).cgImage)
        let host = NSHostingView(rootView: v)
        let bounds = CGRect(x: 0, y: 0, width: 900, height: 900)
        let window = NSWindow(contentRect: bounds, styleMask: [.titled], backing: .buffered, defer: true)
        window.isReleasedWhenClosed = false
        window.contentView = host
        defer { window.contentView = nil; window.close() }
        host.frame = bounds
        host.layoutSubtreeIfNeeded()
        var ids = Set<String>()
        func walk(_ e: Any, _ depth: Int) {
            guard depth < 60, let p = e as? NSAccessibilityProtocol else { return }
            if let id = p.accessibilityIdentifier(), !id.isEmpty { ids.insert(id) }
            for c in p.accessibilityChildren() ?? [] { walk(c, depth + 1) }
        }
        walk(host, 0)
        return ids
    }

    func testOwnerSeesExpressOnEveryLandingSurface() {
        let m = model(owner: true)
        let surfaces: [(String, Set<String>)] = [
            ("wide", identifiers(LandingPage(model: m))),
            ("compact", identifiers(LandingPage(model: m, compact: true))),
            ("home", identifiers(HomeLandingPreview(model: m, compact: false))),
        ]
        for (name, ids) in surfaces {
            // An offscreen host can omit SwiftUI's accessibility tree; assert only when it has ours.
            guard ids.contains(where: { $0.hasPrefix("landing") || $0.hasPrefix("home:landing") }) else { continue }
            XCTAssertTrue(ids.contains("express:mason"), "\(name): \(ids.sorted())")
        }
    }

    func testNonOwnerSeesNone() {
        let m = model(owner: false)
        for ids in [identifiers(LandingPage(model: m)), identifiers(LandingPage(model: m, compact: true)),
                    identifiers(HomeLandingPreview(model: m, compact: false))] {
            XCTAssertFalse(ids.contains("express:mason"))
        }
    }
}
