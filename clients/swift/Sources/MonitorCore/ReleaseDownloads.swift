// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

/// The pure rules of the downloads line on a Releases card (D5, release-downloads series). The daemon
/// computes every number (`TrainReleases.downloads`); this only words them. The Compose core has the
/// same rules in `ReleaseDownloads.kt`, and both test the same vectors.
public enum ReleaseDownloads {
    /// Tracking shorter than this shows "tracking since", so a short history is not read as low demand.
    public static let trackingDays = 30
    /// The click on the line opens the Downloads page (D6).
    public static let downloadsOpenEnabled = true

    public static func lineId(_ project: String) -> String { "releases:downloads:\(project)" }
    public static func trackingId(_ project: String) -> String { "releases:downloads-tracking:\(project)" }
    public static func sparkId(_ project: String) -> String { "releases:downloads-spark:\(project)" }

    /// nil when the train has no downloads (no GitHub repo): no line at all.
    public static func line(_ t: Mason_V1_TrainReleases) -> String? {
        guard t.hasDownloads else { return nil }
        return line(t.downloads)
    }

    public static func line(_ d: Mason_V1_DownloadsSummary) -> String {
        let suspect = d.suspect > 0 ? " · +\(d.suspect) probable scan, not counted" : ""
        return counts(d) + suspect
    }

    /// The line without the probable-scan suffix; the Downloads page words that itself.
    static func counts(_ d: Mason_V1_DownloadsSummary) -> String {
        if d.total == 0 { return "no downloads yet" }
        let noun = d.total == 1 ? "download" : "downloads"
        return "\(d.total) \(noun) · \(d.last7D) last 7 days · \(d.last30D) last 30 days"
    }

    /// "tracking since 2026-11-30" while the history is under 30 days (by the data's own `as_of_ms`).
    public static func trackingLine(_ d: Mason_V1_DownloadsSummary, timeZone: TimeZone = .current) -> String? {
        guard d.trackingSinceMs > 0 else { return nil }
        let span = d.asOfMs > d.trackingSinceMs ? d.asOfMs - d.trackingSinceMs : 0
        if span >= UInt64(trackingDays) * 86_400_000 { return nil }
        let date = Date(timeIntervalSince1970: Double(d.trackingSinceMs) / 1000)
        let formatter = Format.localDateFormatter(timeZone: timeZone)
        formatter.dateFormat = "yyyy-MM-dd"
        return "tracking since \(formatter.string(from: date))"
    }

    /// "as of 2026-12-04 04:00", or "not polled yet".
    public static func asOfText(_ d: Mason_V1_DownloadsSummary, timeZone: TimeZone = .current) -> String {
        asOfText(ms: d.asOfMs, timeZone: timeZone)
    }

    static func asOfText(ms: UInt64, timeZone: TimeZone) -> String {
        guard ms > 0 else { return "not polled yet" }
        let date = Date(timeIntervalSince1970: Double(ms) / 1000)
        let formatter = Format.localDateFormatter(timeZone: timeZone)
        formatter.dateFormat = timeZone.secondsFromGMT(for: date) == 0
            ? "yyyy-MM-dd HH:mm 'UTC'" : "yyyy-MM-dd HH:mm"
        return "as of \(formatter.string(from: date))"
    }
}
