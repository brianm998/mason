// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

/// The pure rules of the downloads line on a Releases card (D5, release-downloads series). The daemon
/// computes every number (`TrainReleases.downloads`); this only words them. The Compose core has the
/// same rules in `ReleaseDownloads.kt`, and both test the same vectors.
public enum ReleaseDownloads {
    /// Tracking shorter than this shows "tracking since", so a short history is not read as low demand.
    public static let trackingDays = 30
    /// The click on the line opens the Downloads page (D6); off until that page exists.
    public static let downloadsOpenEnabled = false

    public static func lineId(_ project: String) -> String { "releases:downloads:\(project)" }
    public static func trackingId(_ project: String) -> String { "releases:downloads-tracking:\(project)" }
    public static func sparkId(_ project: String) -> String { "releases:downloads-spark:\(project)" }

    /// nil when the train has no downloads (no GitHub repo): no line at all.
    public static func line(_ t: Mason_V1_TrainReleases) -> String? {
        guard t.hasDownloads else { return nil }
        return line(t.downloads)
    }

    public static func line(_ d: Mason_V1_DownloadsSummary) -> String {
        if d.total == 0 { return "no downloads yet" }
        let noun = d.total == 1 ? "download" : "downloads"
        return "\(d.total) \(noun) · \(d.last7D) last 7 days · \(d.last30D) last 30 days"
    }

    /// "tracking since 2026-11-30" while the history is under 30 days (by the data's own `as_of_ms`).
    public static func trackingLine(_ d: Mason_V1_DownloadsSummary) -> String? {
        guard d.trackingSinceMs > 0 else { return nil }
        let span = d.asOfMs > d.trackingSinceMs ? d.asOfMs - d.trackingSinceMs : 0
        if span >= UInt64(trackingDays) * 86_400_000 { return nil }
        return "tracking since \(utcDate(d.trackingSinceMs))"
    }

    /// "as of 2026-12-04 12:00 UTC", or "not polled yet".
    public static func asOfText(_ d: Mason_V1_DownloadsSummary) -> String {
        if d.asOfMs == 0 { return "not polled yet" }
        return "as of \(utcDate(d.asOfMs)) \(utcTime(d.asOfMs)) UTC"
    }

    /// Civil date of a Unix time in UTC, by hand (no locale or time zone to go wrong).
    public static func utcDate(_ ms: UInt64) -> String {
        let z = Int(ms / 86_400_000) + 719_468
        let era = z / 146_097
        let doe = z - era * 146_097
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100)
        let mp = (5 * doy + 2) / 153
        let d = doy - (153 * mp + 2) / 5 + 1
        let m = mp < 10 ? mp + 3 : mp - 9
        let y = yoe + era * 400 + (m <= 2 ? 1 : 0)
        return String(format: "%04d-%02d-%02d", y, m, d)
    }

    static func utcTime(_ ms: UInt64) -> String {
        let s = Int(ms / 1000) % 86_400
        return String(format: "%02d:%02d", s / 3600, s % 3600 / 60)
    }
}
