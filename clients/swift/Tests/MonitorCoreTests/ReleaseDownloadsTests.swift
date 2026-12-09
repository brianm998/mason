// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol
import XCTest

@testable import MonitorCore

/// D5: the downloads line rules. The Compose core's ReleaseDownloadsTest checks the same vectors.
final class ReleaseDownloadsTests: XCTestCase {
    private func summary(total: UInt64, since: UInt64 = 1_796_040_000_000, asOf: UInt64 = 1_796_299_200_000) -> Mason_V1_DownloadsSummary {
        .with { $0.total = total; $0.last7D = 11; $0.last30D = 11; $0.trackingSinceMs = since; $0.asOfMs = asOf }
    }

    func testLineVectors() {
        XCTAssertEqual(ReleaseDownloads.line(summary(total: 151)), "151 downloads · 11 last 7 days · 11 last 30 days")
        XCTAssertEqual(ReleaseDownloads.line(summary(total: 1)), "1 download · 11 last 7 days · 11 last 30 days")
        XCTAssertEqual(ReleaseDownloads.line(summary(total: 0)), "no downloads yet")
        XCTAssertNil(ReleaseDownloads.line(Mason_V1_TrainReleases()))
    }

    func testTrackingRule() {
        XCTAssertEqual(ReleaseDownloads.trackingLine(summary(total: 1)), "tracking since 2026-11-30")
        let day: UInt64 = 86_400_000
        let asOf: UInt64 = 1_796_299_200_000
        XCTAssertNotNil(ReleaseDownloads.trackingLine(summary(total: 1, since: asOf - 29 * day)))
        XCTAssertNil(ReleaseDownloads.trackingLine(summary(total: 1, since: asOf - 30 * day)))
        XCTAssertNil(ReleaseDownloads.trackingLine(summary(total: 1, since: 0)))
    }

    func testAsOfText() {
        XCTAssertEqual(ReleaseDownloads.asOfText(summary(total: 1)), "as of 2026-12-03 12:00 UTC")
        XCTAssertEqual(ReleaseDownloads.asOfText(summary(total: 1, asOf: 0)), "not polled yet")
        XCTAssertEqual(ReleaseDownloads.utcDate(0), "1970-01-01")
        XCTAssertEqual(ReleaseDownloads.utcDate(1_709_164_800_000), "2024-02-29")
    }

    func testSparklinePoints() {
        XCTAssertEqual(GraphLayout.sparkline([0, 5, 10], width: 100, height: 20),
                       [.init(x: 0, y: 20), .init(x: 50, y: 10), .init(x: 100, y: 0)])
        XCTAssertEqual(GraphLayout.sparkline([0, 0], width: 10, height: 4), [.init(x: 0, y: 4), .init(x: 10, y: 4)])
        XCTAssertTrue(GraphLayout.sparkline([3], width: 10, height: 4).isEmpty)
    }

    func testGoldenWithTrackedHistory() throws {
        let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appendingPathComponent("../../../../schemas/golden/downloads/build-assets.json").standardized
        let all = try JSONSerialization.jsonObject(with: Data(contentsOf: root)) as! [String: Any]
        let v = try Mason_V1_View(jsonUTF8Data: JSONSerialization.data(withJSONObject: all["releases"]!))
        guard case .releases(let r)? = v.body else { return XCTFail("no releases view") }
        let d = r.trains[0].downloads
        XCTAssertEqual(ReleaseDownloads.line(r.trains[0]), "151 downloads · 11 last 7 days · 11 last 30 days")
        XCTAssertEqual(d.daily30.count, 30)
    }
}
