// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// #2820: the Express dialog's screens drawn offscreen (ImageRenderer; nothing is put on screen).
@MainActor
final class ExpressSnapshotTests: XCTestCase {
    private func render<V: View>(_ v: V) -> [UInt8]? {
        let r = ImageRenderer(content: v.environment(\.theme, Theme(dark: false, scale: 1)))
        r.scale = 1
        guard let cg = r.cgImage, cg.width > 50, cg.height > 50 else { return nil }
        return NSBitmapImageRep(cgImage: cg).representation(using: .png, properties: [:]).map { [UInt8]($0) }
    }

    func testBothScreensDraw() {
        let rows = [
            ExpressRow(task: 1, key: "#1", title: "One", batch: 7, outcome: "lands alone", canLand: true),
            ExpressRow(task: 3, key: "#3", title: "Three", batch: 0, outcome: "lands next", canLand: true),
        ]
        var d = ExpressDialog(project: "mason", rows: rows, runningBatch: 7, batchTasks: [1], pauseActive: false)
        let choose = render(ExpressDialogView(dialog: .constant(d), pause: {}, end: {}, confirm: {}, cancel: {}))
        d.screen = .landNow
        d.setAll(true)
        let list = render(ExpressDialogView(dialog: .constant(d), pause: {}, end: {}, confirm: {}, cancel: {}))
        XCTAssertNotNil(choose)
        XCTAssertNotNil(list)
        XCTAssertNotEqual(choose, list)
    }
}
