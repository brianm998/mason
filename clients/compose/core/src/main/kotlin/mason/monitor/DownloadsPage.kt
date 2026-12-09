// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import java.time.Instant
import java.time.ZoneOffset
import java.time.format.DateTimeFormatter
import mason.v1.DownloadAsset
import mason.v1.DownloadBucket
import mason.v1.DownloadRelease
import mason.v1.Downloads

/**
 * The pure rules of the Downloads page (D6, release-downloads series). The daemon computes every
 * number (the DOWNLOADS view); this words them and lays them out. The Swift core has the same rules
 * in `DownloadsPage.swift`, and both test `schemas/golden/downloads/page-rules.json`.
 */
object DownloadsRules {
    val UNITS = listOf("day", "week", "month")
    /** The platforms of the chart and the totals, in this order. */
    val PLATFORMS = listOf("macos", "windows", "linux", "other")
    val COLUMNS = listOf("Release", "Published", "Total", "Before tracking", "Last 7 days", "Last 30 days")

    const val PAGE_ID = "downloads:page"
    const val HEADER_ID = "downloads:header"
    const val CHART_ID = "downloads:chart"
    const val BEFORE_ID = "downloads:before"
    const val OTHER_TOGGLE_ID = "downloads:other-toggle"
    fun byId(unit: String) = "downloads:by:$unit"
    fun platformId(name: String) = "downloads:platform:$name"
    fun releaseId(tag: String) = "downloads:release:$tag"
    fun assetId(id: Long) = "downloads:asset:$id"

    /** Segment heights and the whole bar are fractions of the largest kept bucket. */
    data class Bar(
        val start: String, val macos: Double, val windows: Double, val linux: Double, val other: Double,
        val total: Double,
        /** What hover or tap shows: the date, the count and its split. */
        val tip: String = "",
    ) {
        fun fraction(platform: String): Double = when (platform) {
            "macos" -> macos
            "windows" -> windows
            "linux" -> linux
            else -> other
        }
    }

    data class Share(val name: String, val total: Long, val percent: Int)

    /** [cells]: tag, published, total, before tracking, last 7 days, last 30 days. */
    data class Row(val id: Long, val tag: String, val cells: List<String>, val assets: List<DownloadAsset>)

    data class Group(val heading: String?, val rows: List<Row>)

    /** The releases the page lists: other (CI) releases only when [other] is set. */
    private fun shown(d: Downloads, other: Boolean): List<DownloadRelease> =
        d.releases.filter { other || it.class_ != "other" }

    /** null when the project has no GitHub repo. */
    fun headerLine(d: Downloads, other: Boolean): String? {
        if (!d.has_repo) return null
        val rs = shown(d, other)
        val total = rs.sumOf { it.total }
        if (total == 0L) return "no downloads yet"
        val noun = if (total == 1L) "download" else "downloads"
        return "$total $noun · ${rs.sumOf { it.last_7d }} last 7 days · ${rs.sumOf { it.last_30d }} last 30 days"
    }

    fun trackingLine(d: Downloads): String? = if (d.tracking_since.isEmpty()) null else "tracking since ${d.tracking_since}"

    fun asOfText(d: Downloads): String {
        if (d.as_of_ms == 0L) return "not polled yet"
        return "as of ${ReleaseDownloads.utcDate(d.as_of_ms)} ${TIME.format(Instant.ofEpochMilli(d.as_of_ms))} UTC"
    }

    private val TIME = DateTimeFormatter.ofPattern("HH:mm").withZone(ZoneOffset.UTC)

    /** The honest figure for what GitHub kept no history of; null at zero or with no tracking date. */
    fun beforeNote(d: Downloads): String? {
        if (d.before_tracking <= 0L || d.tracking_since.isEmpty()) return null
        val noun = if (d.before_tracking == 1L) "download" else "downloads"
        return "${d.before_tracking} $noun before tracking began on ${d.tracking_since} (GitHub keeps no history)"
    }

    /** One bar per bucket, in the daemon's order; a bucket that starts before tracking began is dropped. */
    fun bars(d: Downloads): List<Bar> {
        val kept = d.buckets.filter { d.tracking_since.isEmpty() || it.start >= d.tracking_since }
        val top = (kept.maxOfOrNull { it.total } ?: 0L).toDouble()
        val f = { n: Long -> if (top > 0) n / top else 0.0 }
        return kept.map { Bar(it.start, f(it.macos), f(it.windows), f(it.linux), f(it.other), f(it.total), tip(it)) }
    }

    /** "2026-12-02: 11 downloads (macos 6, linux 5)". */
    fun tip(b: DownloadBucket): String {
        val parts = listOf("macos" to b.macos, "windows" to b.windows, "linux" to b.linux, "other" to b.other)
            .filter { it.second > 0 }.joinToString(", ") { "${it.first} ${it.second}" }
        val noun = if (b.total == 1L) "download" else "downloads"
        return "${b.start}: ${b.total} $noun" + if (parts.isEmpty()) "" else " ($parts)"
    }

    /** Platforms with downloads, in fixed order, with rounded shares; none when the sum is zero. */
    fun shares(d: Downloads): List<Share> {
        val p = d.platforms ?: return emptyList()
        val all = listOf("macos" to p.macos, "windows" to p.windows, "linux" to p.linux, "other" to p.other)
        val sum = all.sumOf { it.second }
        if (sum <= 0L) return emptyList()
        return all.filter { it.second > 0 }.map { Share(it.first, it.second, ((200 * it.second + sum) / (2 * sum)).toInt()) }
    }

    /** Newest first (published, then id), grouped under train headings when any release is a train's. */
    fun groups(d: Downloads, other: Boolean): List<Group> {
        val rs = shown(d, other).sortedWith(compareByDescending<DownloadRelease> { it.published }.thenByDescending { it.id })
        val titled = rs.any { it.class_ == "train" }
        val order = mutableListOf<String?>()
        val rows = mutableMapOf<String?, MutableList<Row>>()
        for (r in rs) {
            val heading = when {
                !titled -> null
                r.class_ == "train" -> r.train.ifEmpty { "Releases" }
                r.class_ == "versioned" -> "Versions"
                else -> "Other releases"
            }
            val row = Row(
                r.id, r.tag,
                listOf(r.tag, r.published.ifEmpty { "—" }, r.total.toString(), r.before_tracking.toString(), r.last_7d.toString(), r.last_30d.toString()),
                r.assets,
            )
            if (heading !in rows) order += heading
            rows.getOrPut(heading) { mutableListOf() } += row
        }
        return order.map { Group(it, rows.getValue(it)) }
    }

    fun assetLine(a: DownloadAsset): String = "${a.name} · ${a.platform} · ${a.total}"

    fun toggleLabel(hidden: Int, on: Boolean): String = when {
        on -> "Hide other releases"
        hidden == 0 -> "Show other releases"
        else -> "Show $hidden other ${if (hidden == 1) "release" else "releases"}"
    }

    /** Why the page has nothing to chart, or null. */
    fun emptyText(d: Downloads, other: Boolean): String? = when {
        !d.has_repo -> "This project has no GitHub repo, so there are no downloads to show."
        shown(d, other).isEmpty() -> "No releases to show yet."
        else -> null
    }
}
