// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// s2341: the pair sheet shows the code grouped and a countdown from a fixed (injected) clock.
@MainActor
final class PairSheetTests: XCTestCase {
    func testRendersOffscreenWithAFixedClock() {
        let model = MonitorModel()
        model.pairOffer = PairOffer(code: "12345678", role: "owner", url: "mason://pair?x=1", hosts: ["m.local"],
                                    expiresInS: 120, issuedAtMs: 1_000_000)
        let sheet = PairSheet(model: model, close: {}, clock: { Date(timeIntervalSince1970: 1_061) })
        let r = ImageRenderer(content: sheet)
        XCTAssertNotNil(r.cgImage)
        let o = model.pairOffer!
        XCTAssertEqual(o.grouped, "1234 5678")
        XCTAssertEqual(o.countdownText(nowMs: 1_061_000), "Expires in 0:59")
    }
}
