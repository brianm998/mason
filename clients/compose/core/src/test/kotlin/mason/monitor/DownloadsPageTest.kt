// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.Downloads
import mason.v1.DownloadBucket
import mason.v1.View
import mason.v1.ViewKind
import java.io.File
import kotlin.test.*

/** s2162: the Downloads page rules against the shared vectors (schemas/golden/downloads/page-rules.json). */
class DownloadsPageTest {
    private fun file(name: String): Map<String, Any?> =
        Codec.json(File("../../../schemas/golden/downloads/$name").readText()) ?: error("$name: not JSON")

    private fun golden(name: String): Downloads =
        Codec.message(Codec.body(file("$name.json")), View::class.java)!!.downloads!!

    @Suppress("UNCHECKED_CAST")
    @Test
    fun rulesMatchTheSharedVectors() {
        val cases = file("page-rules.json")["cases"] as List<Map<String, Any?>>
        assertTrue(cases.size >= 7)
        for (c in cases) {
            val name = c["name"] as String
            val d = (c["golden"] as String?)?.let { golden(it) }
                ?: Codec.message(Codec.body(c["view"] as Map<String, Any?>), Downloads::class.java)!!
            val other = c["other"] as Boolean
            val e = c["expect"] as Map<String, Any?>
            assertEquals(e["header"], DownloadsRules.headerLine(d, other), name)
            assertEquals(e["tracking"], DownloadsRules.trackingLine(d), name)
            assertEquals(e["asOf"], DownloadsRules.asOfText(d, java.time.ZoneOffset.UTC), name)
            assertEquals(e["beforeNote"], DownloadsRules.beforeNote(d), name)
            assertEquals(e["toggleLabel"], DownloadsRules.toggleLabel(d.hidden_other, other), name)
            assertEquals(e["empty"], DownloadsRules.emptyText(d, other), name)

            val shares = (e["shares"] as List<Map<String, Any?>>).map { listOf(it["name"], (it["total"] as Number).toLong(), (it["percent"] as Number).toInt()) }
            assertEquals(shares, DownloadsRules.shares(d).map { listOf(it.name, it.total, it.percent) }, name)

            val bars = DownloadsRules.bars(d)
            val want = e["bars"] as List<Map<String, Any?>>
            assertEquals(want.map { it["start"] }, bars.map { it.start }, name)
            for ((b, w) in bars.zip(want)) {
                assertEquals(w["macos"] as Double, b.macos, 1e-5, name)
                assertEquals(w["windows"] as Double, b.windows, 1e-5, name)
                assertEquals(w["linux"] as Double, b.linux, 1e-5, name)
                assertEquals(w["other"] as Double, b.other, 1e-5, name)
                assertEquals(w["total"] as Double, b.total, 1e-5, name)
            }

            val groups = DownloadsRules.groups(d, other)
            val wantGroups = e["groups"] as List<Map<String, Any?>>
            assertEquals(wantGroups.map { it["heading"] }, groups.map { it.heading }, name)
            assertEquals(
                wantGroups.map { g -> (g["rows"] as List<Map<String, Any?>>).map { it["cells"] } },
                groups.map { g -> g.rows.map { it.cells } }, name,
            )
            assertEquals(e["assetLines"], groups.flatMap { it.rows }.flatMap { it.assets }.map { DownloadsRules.assetLine(it) }, name)
        }
    }

    @Test
    fun headerLineSumsTheSuspectCountOfShownReleases() {
        val d = Downloads(
            has_repo = true,
            releases = listOf(
                mason.v1.DownloadRelease(class_ = "train", total = 40, suspect = 16),
                mason.v1.DownloadRelease(class_ = "train", total = 22, suspect = 8),
                mason.v1.DownloadRelease(class_ = "other", total = 5, suspect = 5),
            ),
        )
        assertEquals("62 downloads · 0 last 7 days · 0 last 30 days · +24 probable scan", DownloadsRules.headerLine(d, false))
        assertEquals("67 downloads · 0 last 7 days · 0 last 30 days · +29 probable scan", DownloadsRules.headerLine(d, true))
    }

    @Test
    fun noBarIsDrawnBeforeTrackingBegan() {
        val d = golden("tracked-hidden-other")
        val early = DownloadBucket(start = "2026-11-23", macos = 50, total = 50)
        val with = d.copy(buckets = listOf(early) + d.buckets)
        assertEquals(listOf("2026-12-02"), DownloadsRules.bars(with).map { it.start })
        assertEquals("2026-12-02: 11 downloads (macos 6, linux 5)", DownloadsRules.bars(with)[0].tip)
    }

    @Test
    fun theAddressRoundTrips() {
        assertEquals("mason://downloads", Page.Downloads.url)
        assertEquals(Page.Downloads, Page.from("mason://downloads"))
        assertNull(Page.from("mason://downloads/x"))
    }

    @Test
    fun modelAsksForWidthAndOther() {
        val m = MonitorModel()
        m.project = "scratch"
        m.go(Page.Downloads)
        assertEquals("day", m.downloadsBy)
        assertFalse(m.downloadsOther)
        var s = MonitorConnection.subscribeMessage(m).subscribe!!
        assertTrue(ViewKind.DOWNLOADS in s.views)
        assertEquals("day", s.downloads_by)
        assertFalse(s.downloads_other)
        m.pickDownloadsBy("week")
        m.pickDownloadsOther(true)
        s = MonitorConnection.subscribeMessage(m).subscribe!!
        assertEquals("week", s.downloads_by)
        assertTrue(s.downloads_other)
        m.pickDownloadsBy("fortnight")
        assertEquals("week", m.downloadsBy)
    }

    @Test
    fun aViewForAnotherWidthOrSwitchIsDropped() {
        val m = MonitorModel()
        m.project = "scratch"
        val d = golden("tracked-hidden-other")
        m.apply(View(downloads = d))
        assertEquals(d, m.downloads)
        m.pickDownloadsBy("week")
        assertNull(m.downloads)
        m.apply(View(downloads = d))
        assertNull(m.downloads)
        val w = d.copy(by_ = "week")
        m.apply(View(downloads = w))
        assertEquals(w, m.downloads)
        m.pickDownloadsOther(true)
        m.apply(View(downloads = w))
        assertNull(m.downloads)
    }

    @Test
    fun theCardOpensThePage() {
        assertTrue(ReleaseDownloads.DOWNLOADS_OPEN_ENABLED)
    }
}
