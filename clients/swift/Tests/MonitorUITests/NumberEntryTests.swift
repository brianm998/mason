// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// Click-to-type number entry (the in-flight cap row), drawn offscreen with ImageRenderer.
@MainActor
final class NumberEntryTests: XCTestCase {
    private func render<V: View>(_ v: V) -> [UInt8]? {
        let r = ImageRenderer(content: v.environment(\.theme, Theme(dark: false, scale: 1)))
        r.scale = 1
        guard let cg = r.cgImage, cg.width > 50, cg.height > 10 else { return nil }
        return NSBitmapImageRep(cgImage: cg).representation(using: .png, properties: [:]).map { [UInt8]($0) }
    }

    func testInFlightCapRowShowsTheValueThenTheField() {
        let id = "settings:in-flight:cap"
        XCTAssertEqual(NumberEntry.valueID(id), "settings:in-flight:cap:value")
        XCTAssertEqual(NumberEntry.fieldID(id), "settings:in-flight:cap:field")
        func row(editing: Bool) -> NumberEntry {
            NumberEntry(before: "At most", after: "tasks in flight", value: 25, range: 1...200, id: id, editing: editing) { _ in }
        }
        let label = render(row(editing: false))
        let field = render(row(editing: true))
        XCTAssertNotNil(label)
        XCTAssertNotNil(field)
        XCTAssertNotEqual(label, field, "the edit state did not draw a field")
    }
}
