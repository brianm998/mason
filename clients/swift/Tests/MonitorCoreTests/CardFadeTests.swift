// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest

@testable import MonitorCore

/// Task #3057: a waiting card's background is its usual colour at reduced saturation.
final class CardFadeTests: XCTestCase {
    private let colours = ["#2E7D32", "#F9A825", "#C62828", "#6B7280", "#66BB6A", "#FFCA28", "#EF5350", "#9CA3AF"]

    func testNotWaitingIsTheIdentity() {
        for c in colours { XCTAssertEqual(CardFade.hex(c, waiting: false), c) }
    }

    func testWaitingKeepsHueAndLightnessAndLowersSaturation() throws {
        for c in colours {
            let (r, g, b) = try XCTUnwrap(CardFade.rgb(c))
            let (h, s, l) = CardFade.hsl(r, g, b)
            let (r2, g2, b2) = try XCTUnwrap(CardFade.rgb(CardFade.hex(c, waiting: true)))
            let (h2, s2, l2) = CardFade.hsl(r2, g2, b2)
            XCTAssertEqual(h2, h, accuracy: 0.02, c)
            XCTAssertEqual(l2, l, accuracy: 0.01, c)
            XCTAssertEqual(s2, s * CardFade.keep, accuracy: 0.03, c)
        }
    }

    func testContrastAgainstCardTextIsKept() throws {
        func lum(_ c: (Double, Double, Double)) -> Double {
            func f(_ v: Double) -> Double { v <= 0.03928 ? v / 12.92 : pow((v + 0.055) / 1.055, 2.4) }
            return 0.2126 * f(c.0) + 0.7152 * f(c.1) + 0.0722 * f(c.2)
        }
        func ratio(_ a: String, _ b: String) throws -> Double {
            let la = lum(try XCTUnwrap(CardFade.rgb(a))), lb = lum(try XCTUnwrap(CardFade.rgb(b)))
            return (max(la, lb) + 0.05) / (min(la, lb) + 0.05)
        }
        // Card text is the canvas colour: near white in light, near black in dark.
        for (text, bg) in [("#FFFFFF", "#2E7D32"), ("#FFFFFF", "#C62828"), ("#111111", "#66BB6A"), ("#111111", "#EF5350")] {
            let before = try ratio(text, bg)
            let after = try ratio(text, CardFade.hex(bg, waiting: true))
            XCTAssertGreaterThan(after, before * 0.5, bg)
            XCTAssertLessThan(after, before * 2, bg)
        }
    }

    func testPhrases() {
        XCTAssertEqual(CardFade.phrase(waitingOn: ""), "")
        XCTAssertEqual(CardFade.phrase(waitingOn: "landing"), "waiting: for another task to land")
        XCTAssertEqual(CardFade.phrase(waitingOn: "resource"), "waiting: for a resource")
        XCTAssertEqual(CardFade.phrase(waitingOn: "other"), "waiting")
    }

    func testContentCopiesWaitingOnFromRowAndNode() {
        var r = Mason_V1_TaskRow()
        r.id = 4; r.state = "queued"; r.waitingOn = "landing"
        let c = TaskCardContent(row: r)
        XCTAssertEqual(c.waitingOn, "landing")
        XCTAssertTrue(c.isWaiting)
        XCTAssertEqual(c.waitingPhrase, "waiting: for another task to land")
        var n = Mason_V1_GraphNode()
        n.id = 4; n.status = "waiting"; n.row = r
        XCTAssertEqual(TaskCardContent(node: n).waitingOn, "landing")
        XCTAssertEqual(GraphHoverPanel(n).waitingPhrase, "waiting: for another task to land")
        XCTAssertTrue(GraphHoverPanel(n).accessibilityLabel(key: "#4").contains("waiting: for another task to land"))
        r.waitingOn = ""
        XCTAssertFalse(TaskCardContent(row: r).isWaiting)
    }
}
