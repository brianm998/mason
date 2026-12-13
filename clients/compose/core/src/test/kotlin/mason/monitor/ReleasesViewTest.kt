// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.View
import java.io.File
import kotlin.test.*

/** The five golden Releases/Release views (schemas/golden/releases) decode into the generated types. */
class ReleasesViewTest {
    private fun golden(name: String): Map<String, View> {
        val text = File("../../../schemas/golden/releases/$name.json").readText()
        val parts = Codec.json(text) ?: error("$name: not JSON")
        return parts.mapValues { (k, v) ->
            @Suppress("UNCHECKED_CAST")
            val one = Codec.body(v as Map<String, Any?>)
            Codec.message(one, View::class.java) ?: error("$name.$k: does not decode")
        }
    }

    @Test
    fun anUnconfiguredProjectHasNoSetup() {
        val v = golden("unconfigured").getValue("releases").releases!!
        assertEquals("app", v.project)
        assertEquals(mason.v1.SetupState.SETUP_NONE, v.setup)
        assertTrue(v.trains.isEmpty())
    }

    @Test
    fun anIdleTrainShowsItsPublicBuildAndDrafts() {
        val g = golden("idle-train")
        val t = g.getValue("releases").releases!!.trains.single()
        assertEquals("1.0.0", t.last_public!!.version)
        assertEquals(2, t.drafts!!.count)
        assertEquals("idle", t.phase)
        assertTrue(t.release_now!!.enabled)
        assertEquals(1L, g.getValue("release").release!!.history.last().public_build)
    }

    @Test
    fun aRunningBuildHasOneStartedStepAndReleaseNowIsOff() {
        val g = golden("running")
        assertEquals("running", g.getValue("releases").releases!!.trains.single().phase)
        assertFalse(g.getValue("releases").releases!!.trains.single().release_now!!.enabled)
        assertEquals("started", g.getValue("release").release!!.steps.last().state)
    }

    @Test
    fun failedBuildsNameTheNextSafeAction() {
        for (name in listOf("failed-before-upload", "failed-after-upload")) {
            val r = golden(name).getValue("release").release!!
            assertEquals(name, r.outcome)
            assertTrue(r.errors!!.next_action.isNotEmpty())
        }
    }

    @Test
    fun notSetUpProjectShowsDownloadsOnlyWithARepo() {
        val bare = mason.v1.ReleasesView(project = "app", setup = mason.v1.SetupState.SETUP_NONE)
        assertNull(ReleaseDownloads.line(Releases.trains(bare)[0]))
        val d = mason.v1.DownloadsSummary(total = 7, last_7d = 2, last_30d = 5)
        val t = Releases.trains(bare.copy(downloads = d))[0]
        assertEquals("7 downloads · 2 last 7 days · 5 last 30 days", ReleaseDownloads.line(t))
        assertTrue(ReleaseDownloads.DOWNLOADS_OPEN_ENABLED)
    }
}
