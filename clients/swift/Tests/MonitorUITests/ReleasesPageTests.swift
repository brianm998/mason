// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// s2082: the Releases page and sidebar block drawn offscreen (ImageRenderer; nothing is put on
/// screen). The pure rules are in MonitorCoreTests/ReleasesTests; this checks the views draw.
@MainActor
final class ReleasesPageTests: XCTestCase {
    private func releases(_ name: String) throws -> Mason_V1_ReleasesView {
        let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appendingPathComponent("../../../../schemas/golden/releases/\(name).json").standardized
        let all = try JSONSerialization.jsonObject(with: Data(contentsOf: root)) as! [String: Any]
        let inner = (all["releases"] as! [String: Any])["releases"]!
        return try Mason_V1_ReleasesView(jsonUTF8Data: JSONSerialization.data(withJSONObject: inner))
    }

    private func model(_ name: String) throws -> MonitorModel {
        let m = MonitorModel()
        m.project = "app"
        m.releases = try releases(name)
        return m
    }

    private func draws<V: View>(_ v: V) -> Bool {
        let r = ImageRenderer(content: v.environment(\.theme, Theme(dark: false, scale: 1)).frame(width: 600, height: 700))
        r.scale = 1
        return r.cgImage != nil
    }

    func testPageAndCardDraw() throws {
        XCTAssertTrue(draws(ReleasesPage(model: try model("idle-train"))))
        XCTAssertTrue(draws(ReleasesPage(model: try model("running"), readOnly: true)))
        XCTAssertTrue(draws(ReleasesPage(model: try model("unconfigured"))))
    }

    func testSidebarRowIdAndEntries() throws {
        let m = try model("idle-train")
        let ids = m.sidebarEntries.compactMap { e -> String? in
            if case .releasesRow(let p, _, _) = e { return Releases.sidebarId(p) } else { return nil }
        }
        XCTAssertEqual(ids, ["sidebar:releases:app"])
        XCTAssertTrue(draws(SidebarPane(model: m, width: 300)))
    }

    func testPageIdsAreStable() throws {
        let t = try releases("idle-train").trains[0]
        XCTAssertEqual(Releases.gearId("app"), "releases-gear:app")
        XCTAssertEqual(Releases.countsId("in-flight", "app"), "releases:counts:in-flight:app")
        XCTAssertEqual(Releases.sidebarId("app"), "sidebar:releases:app")
        XCTAssertEqual(t.drafts.count, 2)
    }
}
