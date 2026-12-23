// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.DownloadsSummary
import mason.v1.TrainReleases
import java.io.File
import kotlin.test.*

/** D5: the downloads line rules. The Swift core's ReleaseDownloadsTests checks the same vectors. */
class ReleaseDownloadsTest {
    private val asOfMs = 1_796_299_200_000L
    private fun summary(total: Long, since: Long = 1_796_040_000_000L, asOf: Long = asOfMs) =
        DownloadsSummary(total = total, last_7d = 11, last_30d = 11, tracking_since_ms = since, as_of_ms = asOf)

    @Test
    fun lineVectors() {
        assertEquals("151 downloads · 11 last 7 days · 11 last 30 days", ReleaseDownloads.line(summary(151)))
        assertEquals("1 download · 11 last 7 days · 11 last 30 days", ReleaseDownloads.line(summary(1)))
        assertEquals("no downloads yet", ReleaseDownloads.line(summary(0)))
        assertNull(ReleaseDownloads.line(TrainReleases()))
    }

    @Test
    fun `the line names the suspect count`() {
        val s = summary(62).copy(last_7d = 0, last_30d = 0, suspect = 24)
        assertEquals("62 downloads · 0 last 7 days · 0 last 30 days · +24 probable scan, not counted", ReleaseDownloads.line(s))
        assertEquals("1 download · 11 last 7 days · 11 last 30 days · +1 probable scan, not counted", ReleaseDownloads.line(summary(1).copy(suspect = 1)))
    }

    @Test
    fun `the line is unchanged without suspect`() {
        val s = summary(62).copy(last_7d = 0, last_30d = 0, suspect = 0)
        assertEquals("62 downloads · 0 last 7 days · 0 last 30 days", ReleaseDownloads.line(s))
    }

    @Test
    fun trackingRule() {
        val day = 86_400_000L
        assertEquals("tracking since 2026-11-30", ReleaseDownloads.trackingLine(summary(1), java.time.ZoneOffset.UTC))
        assertNotNull(ReleaseDownloads.trackingLine(summary(1, since = asOfMs - 29 * day)))
        assertNull(ReleaseDownloads.trackingLine(summary(1, since = asOfMs - 30 * day)))
        assertNull(ReleaseDownloads.trackingLine(summary(1, since = 0)))
    }

    @Test
    fun asOfText() {
        val utc = java.time.ZoneOffset.UTC
        val la = java.time.ZoneId.of("America/Los_Angeles")
        assertEquals("as of 2026-12-03 12:00 UTC", ReleaseDownloads.asOfText(summary(1), utc))
        assertEquals("as of 2026-12-03 04:00", ReleaseDownloads.asOfText(summary(1), la))
        assertEquals("not polled yet", ReleaseDownloads.asOfText(summary(1, asOf = 0), la))
        assertEquals("1970-01-01", ReleaseDownloads.localDate(0, utc))
        assertEquals("2024-02-29", ReleaseDownloads.localDate(1_709_164_800_000L, utc))
        // 2026-12-04 07:30 UTC is 23:30 on the 3rd in Los Angeles.
        val late = 1_796_369_400_000L
        assertEquals("as of 2026-12-03 23:30", ReleaseDownloads.asOfText(summary(1, asOf = late), la))
        assertEquals("as of 2026-12-04 07:30 UTC", ReleaseDownloads.asOfText(summary(1, asOf = late), utc))
    }

    @Test
    fun sparklinePoints() {
        assertEquals(
            listOf(GraphLayout.Point(0.0, 20.0), GraphLayout.Point(50.0, 10.0), GraphLayout.Point(100.0, 0.0)),
            GraphLayout.sparkline(listOf(0, 5, 10), 100.0, 20.0),
        )
        assertEquals(listOf(GraphLayout.Point(0.0, 4.0), GraphLayout.Point(10.0, 4.0)), GraphLayout.sparkline(listOf(0, 0), 10.0, 4.0))
        assertTrue(GraphLayout.sparkline(listOf(3), 10.0, 4.0).isEmpty())
    }
}
