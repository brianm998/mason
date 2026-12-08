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
    fun trackingRule() {
        val day = 86_400_000L
        assertEquals("tracking since 2026-11-30", ReleaseDownloads.trackingLine(summary(1)))
        assertNotNull(ReleaseDownloads.trackingLine(summary(1, since = asOfMs - 29 * day)))
        assertNull(ReleaseDownloads.trackingLine(summary(1, since = asOfMs - 30 * day)))
        assertNull(ReleaseDownloads.trackingLine(summary(1, since = 0)))
    }

    @Test
    fun asOfText() {
        assertEquals("as of 2026-12-03 12:00 UTC", ReleaseDownloads.asOfText(summary(1)))
        assertEquals("not polled yet", ReleaseDownloads.asOfText(summary(1, asOf = 0)))
        assertEquals("1970-01-01", ReleaseDownloads.utcDate(0))
        assertEquals("2024-02-29", ReleaseDownloads.utcDate(1_709_164_800_000L))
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
