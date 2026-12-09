// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// s2162: the Downloads page drawn offscreen (ImageRenderer; nothing is put on screen) from the
/// D4 goldens. The rules are in MonitorCoreTests/DownloadsPageTests.
@MainActor
final class DownloadsPageTests: XCTestCase {
    private func golden(_ name: String) throws -> Mason_V1_Downloads {
        let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appendingPathComponent("../../../../schemas/golden/downloads/\(name).json").standardized
        let all = try JSONSerialization.jsonObject(with: Data(contentsOf: url))
        let v = try Mason_V1_View(jsonUTF8Data: JSONSerialization.data(withJSONObject: all))
        guard case .downloads(let d)? = v.body else { throw NSError(domain: "golden", code: 1) }
        return d
    }

    private func model(_ name: String) throws -> MonitorModel {
        let m = MonitorModel()
        m.project = "scratch"
        m.go(.downloads)
        m.downloads = try golden(name)
        return m
    }

    private func draws<V: View>(_ v: V) -> Bool {
        let r = ImageRenderer(content: v.environment(\.theme, Theme(dark: false, scale: 1)).frame(width: 700, height: 900))
        r.scale = 1
        return r.cgImage != nil
    }

    func testPageDrawsFromEachGolden() throws {
        for name in ["tracked-hidden-other", "one-day", "no-repo"] {
            XCTAssertTrue(draws(DownloadsPage(model: try model(name))), name)
            XCTAssertTrue(draws(DownloadsPage(model: try model(name), readOnly: true)), "\(name) read-only")
        }
        XCTAssertTrue(draws(DownloadsPage(model: MonitorModel())))
    }

    func testIdsAreStable() {
        XCTAssertEqual(DownloadsRules.byId("week"), "downloads:by:week")
        XCTAssertEqual(DownloadsRules.platformId("macos"), "downloads:platform:macos")
        XCTAssertEqual(DownloadsRules.releaseId("v1"), "downloads:release:v1")
        XCTAssertEqual(DownloadsRules.assetId(7), "downloads:asset:7")
        XCTAssertEqual(DownloadsRules.otherToggleId(), "downloads:other-toggle")
    }

    func testSwitchingWidthSubscribesWithIt() throws {
        let m = try model("tracked-hidden-other")
        var asked = 0
        m.subscribe = { asked += 1 }
        m.setDownloadsBy("week")
        XCTAssertEqual(asked, 1)
        XCTAssertEqual(MonitorConnection.subscribe(for: m).downloadsBy, "week")
        m.setDownloadsOther(true)
        XCTAssertEqual(asked, 2)
        XCTAssertTrue(MonitorConnection.subscribe(for: m).downloadsOther)
    }
}
