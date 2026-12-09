// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// s2105: the release build page drawn offscreen (ImageRenderer; nothing is put on screen), for
/// the five builds of the task: running, ready draft, public with superseded drafts, failed
/// before upload and failed after upload. The rules are in MonitorCoreTests/ReleaseBuildTests.
@MainActor
final class ReleaseBuildPageTests: XCTestCase {
    private func root(_ name: String) throws -> Mason_V1_ReleaseView {
        let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appendingPathComponent("../../../../schemas/golden/releases/\(name).json").standardized
        let all = try JSONSerialization.jsonObject(with: Data(contentsOf: url)) as! [String: Any]
        let v = try Mason_V1_View(jsonUTF8Data: JSONSerialization.data(withJSONObject: all["release"]!))
        guard case .release(let r)? = v.body else { throw NSError(domain: "golden", code: 1) }
        return r
    }

    private func model(_ name: String) throws -> (MonitorModel, UInt64) {
        let m = MonitorModel()
        m.project = "app"
        let v = try root(name)
        m.releaseBuild = v
        return (m, v.id)
    }

    private func draws<V: View>(_ v: V) -> Bool {
        let r = ImageRenderer(content: v.environment(\.theme, Theme(dark: false, scale: 1)).frame(width: 700, height: 1400))
        r.scale = 1
        return r.cgImage != nil
    }

    func testTheFiveBuildsDraw() throws {
        for n in ["running", "ready-draft", "public-superseded", "failed-before-upload", "failed-after-upload"] {
            let (m, id) = try model(n)
            XCTAssertTrue(draws(ReleaseBuildPage(model: m, id: id)), n)
        }
    }

    func testReadOnlyAndOwnerViewsDraw() throws {
        let (m, id) = try model("public-superseded")
        m.isOwner = true
        XCTAssertTrue(draws(ReleaseBuildPage(model: m, id: id)))
        XCTAssertTrue(draws(ReleaseBuildPage(model: m, id: id, readOnly: true)))
    }

    func testOnlySafeButtonsPerBuild() throws {
        let expected: [String: [String]] = [
            "running": [], "ready-draft": [], "public-superseded": [],
            "failed-before-upload": ["Retry"],
            "failed-after-upload": ["Re-run failed jobs", "Watch", "Clear failed"],
        ]
        for (n, labels) in expected {
            XCTAssertEqual(ReleaseBuild.buttons(try root(n)).map(\.label), labels, n)
        }
    }

    func testPageIdsAreStable() {
        XCTAssertEqual(ReleaseBuild.id("cleanup"), "release-build:cleanup")
        XCTAssertEqual(ReleaseBuild.Action.retry.rawValue, "retry")
    }

    private func downloadsModel(_ visibility: String) throws -> (MonitorModel, UInt64) {
        let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appendingPathComponent("../../../../schemas/golden/downloads/build-assets.json").standardized
        let all = try JSONSerialization.jsonObject(with: Data(contentsOf: url)) as! [String: Any]
        let v = try Mason_V1_View(jsonUTF8Data: JSONSerialization.data(withJSONObject: all["release"]!))
        guard case .release(var r)? = v.body else { throw NSError(domain: "golden", code: 1) }
        r.visibility = visibility
        let m = MonitorModel()
        m.project = "scratch"
        m.releaseBuild = r
        return (m, r.id)
    }

    func testDownloadsDrawForEveryVisibility() throws {
        for vis in ["draft", "public", "superseded", "discarded", "failed"] {
            let (m, id) = try downloadsModel(vis)
            XCTAssertTrue(draws(ReleaseBuildPage(model: m, id: id)), vis)
            XCTAssertTrue(draws(ReleaseBuildPage(model: m, id: id, readOnly: true)), vis)
        }
        XCTAssertEqual(ReleaseBuild.id("downloads-asset:1"), "release-build:downloads-asset:1")
    }
}
