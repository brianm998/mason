// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

/// The pure rules of the Downloads page (D6, release-downloads series). The daemon computes every
/// number (the DOWNLOADS view); this words them and lays them out. The Compose core has the same
/// rules in `DownloadsPage.kt`, and both test `schemas/golden/downloads/page-rules.json`.
public enum DownloadsRules {
    public static let units = ["day", "week", "month"]
    /// The platforms of the chart and the totals, in this order.
    public static let platforms = ["macos", "windows", "linux", "other"]

    public static func pageId() -> String { "downloads:page" }
    public static func headerId() -> String { "downloads:header" }
    public static func byId(_ unit: String) -> String { "downloads:by:\(unit)" }
    public static func chartId() -> String { "downloads:chart" }
    public static func beforeId() -> String { "downloads:before" }
    public static func platformId(_ name: String) -> String { "downloads:platform:\(name)" }
    public static func releaseId(_ tag: String) -> String { "downloads:release:\(tag)" }
    public static func assetId(_ id: UInt64) -> String { "downloads:asset:\(id)" }
    public static func otherToggleId() -> String { "downloads:other-toggle" }

    public struct Bar: Equatable, Sendable {
        public var start: String
        /// Segment heights and the whole bar, as fractions of the largest kept bucket.
        public var macos: Double, windows: Double, linux: Double, other: Double, total: Double
        /// What hover or tap shows: the date, the count and its split.
        public var tip: String = ""
    }

    public struct Share: Equatable, Sendable {
        public var name: String
        public var total: UInt64
        public var percent: Int
    }

    public struct Row: Equatable, Sendable {
        public var id: UInt64
        public var tag: String
        /// tag, published, total, before tracking, last 7 days, last 30 days.
        public var cells: [String]
        public var assets: [Mason_V1_DownloadAsset]
    }

    public struct Group: Equatable, Sendable {
        public var heading: String?
        public var rows: [Row]
    }

    /// The releases the page lists: other (CI) releases only when `other` is set.
    static func shown(_ d: Mason_V1_Downloads, other: Bool) -> [Mason_V1_DownloadRelease] {
        d.releases.filter { other || $0.class != "other" }
    }

    /// nil when the project has no GitHub repo.
    public static func headerLine(_ d: Mason_V1_Downloads, other: Bool) -> String? {
        guard d.hasRepo_p else { return nil }
        let rs = shown(d, other: other)
        var s = Mason_V1_DownloadsSummary()
        s.total = rs.reduce(0) { $0 + $1.total }
        s.last7D = rs.reduce(0) { $0 + $1.last7D }
        s.last30D = rs.reduce(0) { $0 + $1.last30D }
        let suspect = rs.reduce(0) { $0 + $1.suspect }
        return ReleaseDownloads.counts(s) + (suspect > 0 ? " · +\(suspect) probable scan" : "")
    }

    public static func trackingLine(_ d: Mason_V1_Downloads) -> String? {
        d.trackingSince.isEmpty ? nil : "tracking since \(d.trackingSince)"
    }

    public static func asOfText(_ d: Mason_V1_Downloads, timeZone: TimeZone = .current) -> String {
        ReleaseDownloads.asOfText(ms: d.asOfMs, timeZone: timeZone)
    }

    /// The honest figure for what GitHub kept no history of; nil at zero or with no tracking date.
    public static func beforeNote(_ d: Mason_V1_Downloads) -> String? {
        guard d.beforeTracking > 0, !d.trackingSince.isEmpty else { return nil }
        let noun = d.beforeTracking == 1 ? "download" : "downloads"
        return "\(d.beforeTracking) \(noun) before tracking began on \(d.trackingSince) (GitHub keeps no history)"
    }

    /// One bar per bucket, in the daemon's order. A bucket that starts before tracking began is
    /// dropped: there is no history to draw there.
    public static func bars(_ d: Mason_V1_Downloads) -> [Bar] {
        let kept = d.buckets.filter { d.trackingSince.isEmpty || $0.start >= d.trackingSince }
        let top = Double(kept.map(\.total).max() ?? 0)
        return kept.map {
            let f = { (n: UInt64) in top > 0 ? Double(n) / top : 0 }
            return Bar(start: $0.start, macos: f($0.macos), windows: f($0.windows), linux: f($0.linux),
                       other: f($0.other), total: f($0.total), tip: tip($0))
        }
    }

    /// "2026-12-02: 11 downloads (macos 6, linux 5)".
    static func tip(_ b: Mason_V1_DownloadBucket) -> String {
        let parts = [("macos", b.macos), ("windows", b.windows), ("linux", b.linux), ("other", b.other)]
            .filter { $0.1 > 0 }.map { "\($0.0) \($0.1)" }
        let noun = b.total == 1 ? "download" : "downloads"
        return "\(b.start): \(b.total) \(noun)" + (parts.isEmpty ? "" : " (\(parts.joined(separator: ", ")))")
    }

    /// Platforms with downloads, in fixed order, with rounded shares; none when the sum is zero.
    public static func shares(_ d: Mason_V1_Downloads) -> [Share] {
        let p = d.platforms
        let all: [(String, UInt64)] = [("macos", p.macos), ("windows", p.windows), ("linux", p.linux), ("other", p.other)]
        let sum = all.reduce(0) { $0 + $1.1 }
        guard sum > 0 else { return [] }
        return all.filter { $0.1 > 0 }.map { Share(name: $0.0, total: $0.1, percent: Int((200 * $0.1 + sum) / (2 * sum))) }
    }

    /// Newest first (published, then id), grouped under train headings when any release is a
    /// train's; otherwise one group without a heading.
    public static func groups(_ d: Mason_V1_Downloads, other: Bool) -> [Group] {
        let rs = shown(d, other: other).sorted { ($0.published, $0.id) > ($1.published, $1.id) }
        let titled = rs.contains { $0.class == "train" }
        var out: [Group] = []
        for r in rs {
            let heading: String? = !titled ? nil
                : r.class == "train" ? (r.train.isEmpty ? "Releases" : r.train)
                : r.class == "versioned" ? "Versions" : "Other releases"
            let row = Row(id: r.id, tag: r.tag, cells: [r.tag, r.published.isEmpty ? "—" : r.published, String(r.total),
                                                         String(r.beforeTracking), String(r.last7D), String(r.last30D)],
                          assets: r.assets)
            if let i = out.firstIndex(where: { $0.heading == heading }) { out[i].rows.append(row) }
            else { out.append(Group(heading: heading, rows: [row])) }
        }
        return out
    }

    public static let columns = ["Release", "Published", "Total", "Before tracking", "Last 7 days", "Last 30 days"]

    public static func assetLine(_ a: Mason_V1_DownloadAsset) -> String { "\(a.name) · \(a.platform) · \(a.total)" }

    public static func toggleLabel(hidden: UInt32, on: Bool) -> String {
        if on { return "Hide other releases" }
        if hidden == 0 { return "Show other releases" }
        return "Show \(hidden) other \(hidden == 1 ? "release" : "releases")"
    }

    /// Why the page has nothing to chart, or nil.
    public static func emptyText(_ d: Mason_V1_Downloads, other: Bool) -> String? {
        if !d.hasRepo_p { return "This project has no GitHub repo, so there are no downloads to show." }
        if shown(d, other: other).isEmpty { return "No releases to show yet." }
        return nil
    }
}
