// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol
import XCTest

@testable import MonitorCore

/// D5: the downloads line rules. The Compose core's ReleaseDownloadsTest checks the same vectors.
final class ReleaseDownloadsTests: XCTestCase {
    private let utc = TimeZone(identifier: "UTC")!
    private let losAngeles = TimeZone(identifier: "America/Los_Angeles")!

    private func summary(total: UInt64, since: UInt64 = 1_796_040_000_000, asOf: UInt64 = 1_796_299_200_000) -> Mason_V1_DownloadsSummary {
        .with { $0.total = total; $0.last7D = 11; $0.last30D = 11; $0.trackingSinceMs = since; $0.asOfMs = asOf }
    }

    func testLineVectors() {
        XCTAssertEqual(ReleaseDownloads.line(summary(total: 151)), "151 downloads · 11 last 7 days · 11 last 30 days")
        XCTAssertEqual(ReleaseDownloads.line(summary(total: 1)), "1 download · 11 last 7 days · 11 last 30 days")
        XCTAssertEqual(ReleaseDownloads.line(summary(total: 0)), "no downloads yet")
        XCTAssertNil(ReleaseDownloads.line(Mason_V1_TrainReleases()))
    }

    func testLineNamesTheSuspectCount() {
        var s = summary(total: 62)
        s.last7D = 0; s.last30D = 0; s.suspect = 24
        XCTAssertEqual(ReleaseDownloads.line(s),
                       "62 downloads · 0 last 7 days · 0 last 30 days · +24 probable scan, not counted")
        var one = summary(total: 1)
        one.suspect = 1
        XCTAssertEqual(ReleaseDownloads.line(one),
                       "1 download · 11 last 7 days · 11 last 30 days · +1 probable scan, not counted")
    }

    func testLineIsUnchangedWithoutSuspect() {
        var s = summary(total: 62)
        s.last7D = 0; s.last30D = 0; s.suspect = 0
        XCTAssertEqual(ReleaseDownloads.line(s), "62 downloads · 0 last 7 days · 0 last 30 days")
    }

    func testTrackingRule() {
        XCTAssertEqual(ReleaseDownloads.trackingLine(summary(total: 1), timeZone: utc), "tracking since 2026-11-30")
        let day: UInt64 = 86_400_000
        let asOf: UInt64 = 1_796_299_200_000
        XCTAssertNotNil(ReleaseDownloads.trackingLine(summary(total: 1, since: asOf - 29 * day)))
        XCTAssertNil(ReleaseDownloads.trackingLine(summary(total: 1, since: asOf - 30 * day)))
        XCTAssertNil(ReleaseDownloads.trackingLine(summary(total: 1, since: 0)))
    }

    func testAsOfText() {
        let downloads = summary(total: 1)
        XCTAssertEqual(ReleaseDownloads.asOfText(downloads, timeZone: losAngeles), "as of 2026-12-03 04:00")
        XCTAssertEqual(ReleaseDownloads.asOfText(downloads, timeZone: utc), "as of 2026-12-03 12:00 UTC")
        XCTAssertEqual(ReleaseDownloads.asOfText(summary(total: 1, asOf: 0), timeZone: utc), "not polled yet")
        XCTAssertEqual(ReleaseDownloads.asOfText(summary(total: 1, asOf: 1_709_164_800_000), timeZone: utc),
                       "as of 2024-02-29 00:00 UTC")
    }

    func testLocalDateAcrossMidnight() {
        let instant: UInt64 = 1_796_369_400_000 // Dec 3, 23:30 in Los Angeles
        let downloads = summary(total: 1, since: instant, asOf: instant)
        XCTAssertEqual(ReleaseDownloads.asOfText(downloads, timeZone: losAngeles), "as of 2026-12-03 23:30")
        XCTAssertEqual(ReleaseDownloads.asOfText(downloads, timeZone: utc), "as of 2026-12-04 07:30 UTC")
        XCTAssertEqual(ReleaseDownloads.trackingLine(downloads, timeZone: losAngeles), "tracking since 2026-12-03")
        XCTAssertEqual(ReleaseDownloads.trackingLine(downloads, timeZone: utc), "tracking since 2026-12-04")
    }

    func testUTCSuffixUsesOffsetAtTheInstant() {
        let london = TimeZone(identifier: "Europe/London")!
        XCTAssertEqual(ReleaseDownloads.asOfText(summary(total: 1), timeZone: london), "as of 2026-12-03 12:00 UTC")
        XCTAssertEqual(ReleaseDownloads.asOfText(summary(total: 1, asOf: 1_782_907_200_000), timeZone: london),
                       "as of 2026-07-01 13:00")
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
