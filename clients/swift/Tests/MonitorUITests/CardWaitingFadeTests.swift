// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// Task #3057: a waiting and a ready queued card side by side, drawn offscreen (ImageRenderer).
@MainActor
final class CardWaitingFadeTests: XCTestCase {
    private let theme = Theme(dark: false, scale: 1)

    private func content(id: UInt64, waitingOn: String) -> TaskCardContent {
        var r = Mason_V1_TaskRow()
        r.id = id; r.key = "#\(id)"; r.title = "T"; r.state = "queued"; r.waitingOn = waitingOn
        return TaskCardContent(row: r)
    }

    private func pixel(_ cg: CGImage, x: Int, y: Int) -> (Double, Double, Double)? {
        let rep = NSBitmapImageRep(cgImage: cg)
        guard let c = rep.colorAtPixel(x: x, y: y)?.usingColorSpace(.sRGB) else { return nil }
        return (Double(c.redComponent), Double(c.greenComponent), Double(c.blueComponent))
    }

    func testWaitingCardIsLessSaturatedThanReadyCard() throws {
        let view = HStack(spacing: 8) {
            TaskCard(content: content(id: 1, waitingOn: ""), size: .m)
            TaskCard(content: content(id: 2, waitingOn: "landing"), size: .m)
        }
        .padding(4).environment(\.theme, theme)
        let r = ImageRenderer(content: view)
        r.scale = 1
        let cg = try XCTUnwrap(r.cgImage)
        let ready = try XCTUnwrap(pixel(cg, x: 140, y: 50))
        let waiting = try XCTUnwrap(pixel(cg, x: cg.width - 10, y: 50))
        func sat(_ p: (Double, Double, Double)) -> Double { CardFade.hsl(p.0, p.1, p.2).1 }
        XCTAssertLessThan(sat(waiting), sat(ready))
    }

    func testAccessibilityPhraseIsInTheLabel() {
        XCTAssertEqual(content(id: 2, waitingOn: "resource").waitingPhrase, "waiting: for a resource")
        XCTAssertEqual(content(id: 1, waitingOn: "").waitingPhrase, "")
    }
}
