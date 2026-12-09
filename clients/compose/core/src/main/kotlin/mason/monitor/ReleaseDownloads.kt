// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import java.time.Instant
import java.time.ZoneOffset
import java.time.format.DateTimeFormatter
import mason.v1.DownloadsSummary
import mason.v1.TrainReleases

/**
 * The pure rules of the downloads line on a Releases card (D5, release-downloads series). The daemon
 * computes every number (`TrainReleases.downloads`); this only words them. The Swift core has the
 * same rules in `ReleaseDownloads.swift`, and both test the same vectors.
 */
object ReleaseDownloads {
    /** Tracking shorter than this shows "tracking since", so a short history is not read as low demand. */
    const val TRACKING_DAYS = 30
    /** The click on the line opens the Downloads page (D6); off until that page exists. */
    const val DOWNLOADS_OPEN_ENABLED = false

    fun lineId(project: String) = "releases:downloads:$project"
    fun trackingId(project: String) = "releases:downloads-tracking:$project"
    fun sparkId(project: String) = "releases:downloads-spark:$project"

    /** null when the train has no downloads (no GitHub repo): no line at all. */
    fun line(t: TrainReleases): String? = t.downloads?.let { line(it) }

    fun line(d: DownloadsSummary): String {
        if (d.total == 0L) return "no downloads yet"
        val noun = if (d.total == 1L) "download" else "downloads"
        return "${d.total} $noun · ${d.last_7d} last 7 days · ${d.last_30d} last 30 days"
    }

    /** "tracking since 2026-11-30" while the history is under 30 days (by the data's own `as_of_ms`). */
    fun trackingLine(d: DownloadsSummary): String? {
        if (d.tracking_since_ms <= 0L) return null
        val span = maxOf(0L, d.as_of_ms - d.tracking_since_ms)
        if (span >= TRACKING_DAYS * 86_400_000L) return null
        return "tracking since ${utcDate(d.tracking_since_ms)}"
    }

    /** "as of 2026-12-04 12:00 UTC", or "not polled yet". */
    fun asOfText(d: DownloadsSummary): String {
        if (d.as_of_ms == 0L) return "not polled yet"
        return "as of ${utcDate(d.as_of_ms)} ${TIME.format(Instant.ofEpochMilli(d.as_of_ms))} UTC"
    }

    private val DATE = DateTimeFormatter.ofPattern("yyyy-MM-dd").withZone(ZoneOffset.UTC)
    private val TIME = DateTimeFormatter.ofPattern("HH:mm").withZone(ZoneOffset.UTC)

    fun utcDate(ms: Long): String = DATE.format(Instant.ofEpochMilli(ms))
}
