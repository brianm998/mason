// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.View
import java.io.File
import kotlin.test.*

/** The golden Downloads views, and the download fields of Releases and Release (schemas/golden/downloads) decode. */
class DownloadsViewTest {
    private fun parts(name: String): Map<String, Any?> {
        val text = File("../../../schemas/golden/downloads/$name.json").readText()
        return Codec.json(text) ?: error("$name: not JSON")
    }

    private fun view(name: String): View {
        val one = Codec.body(parts(name))
        return Codec.message(one, View::class.java) ?: error("$name: does not decode")
    }

    private fun inner(name: String, key: String): View {
        @Suppress("UNCHECKED_CAST")
        val one = Codec.body(parts(name).getValue(key) as Map<String, Any?>)
        return Codec.message(one, View::class.java) ?: error("$name.$key: does not decode")
    }

    @Test
    fun aProjectWithNoGithubRepoHasNoReleasesAndNoRepo() {
        val d = view("no-repo").downloads!!
        assertEquals("scratch", d.project)
        assertTrue(d.releases.isEmpty())
        assertFalse(d.has_repo)
    }

    @Test
    fun trackedHistoryHidesTheOtherReleasesAndCountsThem() {
        val d = view("tracked-hidden-other").downloads!!
        assertTrue(d.has_repo)
        assertEquals(1, d.hidden_other)
        assertEquals(2, d.releases.size)
        assertEquals(146L, d.releases.first().total)
        assertEquals(140L, d.before_tracking)
        assertEquals("2026-11-30", d.tracking_since)
        assertEquals(11L, d.buckets.single().total)
    }

    @Test
    fun aProjectTrackedForOneDayHasOneWeekBucket() {
        val d = view("one-day").downloads!!
        assertEquals("2026-11-30", d.buckets.single().start)
        assertEquals(3L, d.buckets.single().total)
        assertEquals(10L, d.before_tracking)
    }

    @Test
    fun aReleaseCarriesPerAssetCountsAndTheCardCarriesASummary() {
        val r = inner("build-assets", "release").release!!.downloads!!
        assertEquals(146L, r.total)
        assertEquals(listOf("app.exe", "app.pkg"), r.assets.map { it.name })
        assertEquals(6L, r.week_total)
        val c = inner("build-assets", "releases").releases!!.trains.single().downloads!!
        assertEquals(30, c.daily_30.size)
        assertEquals(151L, c.total)
    }
}
