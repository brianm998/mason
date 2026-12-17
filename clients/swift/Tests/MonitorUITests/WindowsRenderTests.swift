// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// Task 3058: two windows, two models, two pages. Drawn offscreen (ImageRenderer).
@MainActor
final class WindowsRenderTests: XCTestCase {
    private func render(_ model: MonitorModel) -> [UInt8]? {
        let v = RootView(model: model, handlesURLs: false).frame(width: 900, height: 600)
        let r = ImageRenderer(content: v)
        r.scale = 1
        guard let cg = r.cgImage, cg.width > 50, cg.height > 50 else { return nil }
        return NSBitmapImageRep(cgImage: cg).representation(using: .png, properties: [:]).map { [UInt8]($0) }
    }

    private func withHeader(_ m: MonitorModel) {
        var h = Mason_V1_HeaderView()
        h.projects = ["a", "b"]
        var v = Mason_V1_View()
        v.body = .header(h)
        m.apply(v)
    }

    func testTwoRootViewsOnTwoModelsShowDifferentPages() {
        let r = WindowRegistry()
        let a = r.open().model
        let b = r.open().model
        withHeader(a)
        withHeader(b)
        a.go(.health)
        b.go(.settings)
        XCTAssertEqual(a.page, .health)
        XCTAssertEqual(b.page, .settings)
        let ia = render(a)
        let ib = render(b)
        XCTAssertNotNil(ia)
        XCTAssertNotNil(ib)
        XCTAssertNotEqual(ia, ib, "two windows drew the same page")
    }
}
