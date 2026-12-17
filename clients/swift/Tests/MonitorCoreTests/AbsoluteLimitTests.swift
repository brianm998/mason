// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest

@testable import MonitorCore

/// A typed number goes out as an absolute limit, not a step.
@MainActor
final class AbsoluteLimitTests: XCTestCase {
    private func limit(_ c: Mason_V1_Command) -> String? {
        if case .setLimit(let l)? = c.body { return "\(l.resource)=\(l.units)" }
        return nil
    }

    func testRunnerLimitIsSentAsTheTypedNumber() {
        let m = MonitorModel()
        var sent: [Mason_V1_Command] = []
        m.sender = { sent.append($0) }
        m.setRunnerLimit("gha", 12)
        XCTAssertEqual(sent.count, 1)
        XCTAssertEqual(limit(sent[0]), "gha=12")
    }

    func testProviderSessionLimitIsSentAsTheTypedNumber() {
        let m = MonitorModel()
        var sent: [Mason_V1_Command] = []
        m.sender = { sent.append($0) }
        m.setProviderSessionLimit("claude", 9)
        XCTAssertEqual(sent.count, 1)
        XCTAssertEqual(limit(sent[0]), "llm:claude=9")
    }
}
