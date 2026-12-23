// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol
import XCTest

@testable import MonitorCore

/// s2162: the Downloads page rules against the shared vectors (schemas/golden/downloads/page-rules.json),
/// which the Compose core tests too, and the model's width and other-releases switches.
@MainActor
final class DownloadsPageTests: XCTestCase {
    static let dir = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
        .appendingPathComponent("../../../../schemas/golden/downloads").standardized

    static func json(_ name: String) throws -> [String: Any] {
        try JSONSerialization.jsonObject(with: Data(contentsOf: dir.appendingPathComponent(name))) as! [String: Any]
    }

    /// The Downloads message of a golden file (a View with a `downloads` body).
    static func golden(_ name: String) throws -> Mason_V1_Downloads {
        let v = try Mason_V1_View(jsonUTF8Data: JSONSerialization.data(withJSONObject: json("\(name).json")))
        guard case .downloads(let d)? = v.body else { throw NSError(domain: "golden", code: 1) }
        return d
    }

    func testRulesMatchTheSharedVectors() throws {
        let cases = try Self.json("page-rules.json")["cases"] as! [[String: Any]]
        XCTAssertGreaterThanOrEqual(cases.count, 7)
        for c in cases {
            let name = c["name"] as! String
            let d: Mason_V1_Downloads
            if let g = c["golden"] as? String { d = try Self.golden(g) }
            else { d = try Mason_V1_Downloads(jsonUTF8Data: JSONSerialization.data(withJSONObject: c["view"]!)) }
            let other = c["other"] as! Bool
            let e = c["expect"] as! [String: Any]
            XCTAssertEqual(DownloadsRules.headerLine(d, other: other), e["header"] as? String, name)
            XCTAssertEqual(DownloadsRules.trackingLine(d), e["tracking"] as? String, name)
            XCTAssertEqual(DownloadsRules.asOfText(d, timeZone: TimeZone(identifier: "UTC")!),
                           e["asOf"] as? String, name)
            XCTAssertEqual(DownloadsRules.beforeNote(d), e["beforeNote"] as? String, name)
            XCTAssertEqual(DownloadsRules.toggleLabel(hidden: d.hiddenOther, on: other), e["toggleLabel"] as? String, name)
            XCTAssertEqual(DownloadsRules.emptyText(d, other: other), e["empty"] as? String, name)

            let shares = (e["shares"] as! [[String: Any]]).map { ($0["name"] as! String, ($0["total"] as! NSNumber).uint64Value, $0["percent"] as! Int) }
            XCTAssertEqual(DownloadsRules.shares(d).map { [$0.name, "\($0.total)", "\($0.percent)"] },
                           shares.map { [$0.0, "\($0.1)", "\($0.2)"] }, name)

            let bars = DownloadsRules.bars(d)
            let want = e["bars"] as! [[String: Any]]
            XCTAssertEqual(bars.map(\.start), want.map { $0["start"] as! String }, name)
            for (b, w) in zip(bars, want) {
                XCTAssertEqual(b.macos, w["macos"] as! Double, accuracy: 1e-5, name)
                XCTAssertEqual(b.windows, w["windows"] as! Double, accuracy: 1e-5, name)
                XCTAssertEqual(b.linux, w["linux"] as! Double, accuracy: 1e-5, name)
                XCTAssertEqual(b.other, w["other"] as! Double, accuracy: 1e-5, name)
                XCTAssertEqual(b.total, w["total"] as! Double, accuracy: 1e-5, name)
            }

            let groups = DownloadsRules.groups(d, other: other)
            let wantGroups = e["groups"] as! [[String: Any]]
            XCTAssertEqual(groups.map(\.heading), wantGroups.map { $0["heading"] as? String }, name)
            XCTAssertEqual(groups.map { $0.rows.map(\.cells) },
                           wantGroups.map { ($0["rows"] as! [[String: Any]]).map { $0["cells"] as! [String] } }, name)
            XCTAssertEqual(groups.flatMap(\.rows).flatMap(\.assets).map(DownloadsRules.assetLine), e["assetLines"] as! [String], name)
        }
    }

    func testHeaderLineSumsTheSuspectCountOfShownReleases() {
        let d = Mason_V1_Downloads.with {
            $0.hasRepo_p = true
            $0.releases = [
                .with { $0.class = "train"; $0.total = 40; $0.suspect = 16 },
                .with { $0.class = "train"; $0.total = 22; $0.suspect = 8 },
                .with { $0.class = "other"; $0.total = 5; $0.suspect = 5 },
            ]
        }
        XCTAssertEqual(DownloadsRules.headerLine(d, other: false),
                       "62 downloads · 0 last 7 days · 0 last 30 days · +24 probable scan")
        XCTAssertEqual(DownloadsRules.headerLine(d, other: true),
                       "67 downloads · 0 last 7 days · 0 last 30 days · +29 probable scan")
    }

    func testAsOfTextUsesDeviceDate() {
        let d = Mason_V1_Downloads.with { $0.asOfMs = 1_796_369_400_000 }
        let zone = TimeZone(identifier: "America/Los_Angeles")!
        XCTAssertEqual(DownloadsRules.asOfText(d, timeZone: zone), "as of 2026-12-03 23:30")
    }

    func testNoBarIsDrawnBeforeTrackingBegan() throws {
        var d = try Self.golden("tracked-hidden-other")
        var early = Mason_V1_DownloadBucket()
        early.start = "2026-11-23"; early.total = 50; early.macos = 50
        d.buckets.insert(early, at: 0)
        XCTAssertEqual(DownloadsRules.bars(d).map(\.start), ["2026-12-02"])
        XCTAssertEqual(DownloadsRules.bars(d)[0].tip, "2026-12-02: 11 downloads (macos 6, linux 5)")
    }

    func testUrlRoundTrip() {
        XCTAssertEqual(Page.downloads.url.absoluteString, "mason://downloads")
        XCTAssertEqual(Page.from(url: URL(string: "mason://downloads")!), .downloads)
        XCTAssertNil(Page.from(url: URL(string: "mason://downloads/x")!))
    }

    func testModelAsksForWidthAndOther() throws {
        let m = MonitorModel()
        m.project = "scratch"
        m.go(.downloads)
        XCTAssertEqual(m.downloadsBy, "day")
        XCTAssertFalse(m.downloadsOther)
        var s = MonitorConnection.subscribe(for: m)
        XCTAssertTrue(s.views.contains(.downloads))
        XCTAssertEqual(s.downloadsBy, "day")
        XCTAssertFalse(s.downloadsOther)
        m.setDownloadsBy("week")
        m.setDownloadsOther(true)
        s = MonitorConnection.subscribe(for: m)
        XCTAssertEqual(s.downloadsBy, "week")
        XCTAssertTrue(s.downloadsOther)
        m.setDownloadsBy("fortnight")
        XCTAssertEqual(m.downloadsBy, "week")
    }

    func testAViewForAnotherWidthOrSwitchIsDropped() throws {
        let m = MonitorModel()
        m.project = "scratch"
        var d = try Self.golden("tracked-hidden-other")   // by day, other false
        var v = Mason_V1_View(); v.downloads = d
        m.apply(v)
        XCTAssertEqual(m.downloads, d)
        m.setDownloadsBy("week")
        XCTAssertNil(m.downloads)
        m.apply(v)
        XCTAssertNil(m.downloads, "a day view must not fill a week request")
        d.by = "week"; v.downloads = d
        m.apply(v)
        XCTAssertEqual(m.downloads, d)
        m.setDownloadsOther(true)
        m.apply(v)
        XCTAssertNil(m.downloads, "other=false view dropped after asking for other")
    }

    func testTheCardOpensThePage() {
        XCTAssertTrue(ReleaseDownloads.downloadsOpenEnabled)
    }
}
