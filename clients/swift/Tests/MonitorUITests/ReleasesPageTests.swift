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
    private func releases(_ name: String, dir: String = "releases") throws -> Mason_V1_ReleasesView {
        let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appendingPathComponent("../../../../schemas/golden/\(dir)/\(name).json").standardized
        let all = try JSONSerialization.jsonObject(with: Data(contentsOf: root)) as! [String: Any]
        let inner = (all["releases"] as! [String: Any])["releases"]!
        return try Mason_V1_ReleasesView(jsonUTF8Data: JSONSerialization.data(withJSONObject: inner))
    }

    private func model(_ name: String, dir: String = "releases") throws -> MonitorModel {
        let m = MonitorModel()
        m.project = "app"
        m.releases = try releases(name, dir: dir)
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

    func testAllProjectsPageDrawsWithTheNotSetUpCard() throws {
        let m = MonitorModel()
        m.releases = .with {
            $0.projects = [try! releases("idle-train"), try! releases("unconfigured")]
        }
        XCTAssertTrue(draws(ReleasesPage(model: m)))
        XCTAssertTrue(draws(ReleasesPage(model: m, readOnly: true)))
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

    /// D5: the build-assets golden has tracked history (3 days: "tracking since" shows); idle-train has
    /// no downloads, so no line is drawn. Offscreen draws only: ids are checked by the rules.
    func testDownloadsLineAndSparklineDraw() throws {
        let t = try releases("build-assets", dir: "downloads").trains[0]
        XCTAssertEqual(ReleaseDownloads.line(t), "151 downloads · 11 last 7 days · 11 last 30 days")
        XCTAssertEqual(ReleaseDownloads.trackingLine(t.downloads, timeZone: TimeZone(identifier: "UTC")!),
                       "tracking since 2026-11-30")
        XCTAssertEqual(ReleaseDownloads.lineId("app"), "releases:downloads:app")
        XCTAssertEqual(ReleaseDownloads.sparkId("app"), "releases:downloads-spark:app")
        XCTAssertEqual(ReleaseDownloads.trackingId("app"), "releases:downloads-tracking:app")
        XCTAssertTrue(draws(ReleasesPage(model: try model("build-assets", dir: "downloads"))))
        XCTAssertTrue(draws(ReleasesPage(model: try model("build-assets", dir: "downloads"), readOnly: true)))
        XCTAssertNil(ReleaseDownloads.line(try releases("idle-train").trains[0]))
        XCTAssertTrue(draws(ReleasesPage(model: try model("idle-train"))))
    }
}
