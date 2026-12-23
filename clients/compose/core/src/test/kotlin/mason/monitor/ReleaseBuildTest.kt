// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.ReleaseStepView
import mason.v1.ReleaseView
import mason.v1.View
import java.io.File
import kotlin.test.*

/** s2105: the release build page's rules, against the golden views in schemas/golden/releases. */
class ReleaseBuildTest {
    private fun view(name: String): ReleaseView {
        val text = File("../../../schemas/golden/releases/$name.json").readText()
        val parts = Codec.json(text) ?: error("$name: not JSON")
        @Suppress("UNCHECKED_CAST")
        val one = Codec.body(parts.getValue("release") as Map<String, Any?>)
        return Codec.message(one, View::class.java)!!.release!!
    }

    @Test
    fun theAddressRoundTrips() {
        assertEquals("mason://release/7", Page.Release(7).url)
        assertEquals(Page.Release(7), Page.from(Page.Release(7).url))
        assertNull(Page.from("mason://release/x"))
        assertNull(Page.from("mason://release"))
    }

    @Test
    fun buttonsDependOnlyOnOutcomeAndVisibility() {
        assertEquals(emptyList(), ReleaseBuild.buttons(view("running")))
        assertEquals(emptyList(), ReleaseBuild.buttons(view("ready-draft")))
        assertEquals(emptyList(), ReleaseBuild.buttons(view("public-superseded")))
        assertEquals(listOf(ReleaseBuild.Action.Retry), ReleaseBuild.buttons(view("failed-before-upload")))
        assertEquals(
            listOf(ReleaseBuild.Action.RerunFailedJobs, ReleaseBuild.Action.Watch, ReleaseBuild.Action.ClearFailed),
            ReleaseBuild.buttons(view("failed-after-upload")),
        )
        assertEquals(listOf(ReleaseBuild.Action.Watch), ReleaseBuild.buttons("failed-after-upload", "discarded"))
        assertEquals(listOf(ReleaseBuild.Action.Watch), ReleaseBuild.buttons("unconfirmed", "draft"))
        assertEquals(emptyList(), ReleaseBuild.buttons("cancelled", "failed"))
        assertTrue(ReleaseBuild.Action.entries.none { it.label.contains("Publish") })
    }

    @Test
    fun theFailureBoxCarriesTheDaemonsNextAction() {
        val v = view("failed-after-upload")
        val f = assertNotNull(ReleaseBuild.failure(v))
        assertEquals("build", f.step)
        assertEquals(v.errors!!.next_action, f.nextAction)
        assertNull(ReleaseBuild.failure(view("running")))
        val long = v.copy(log_tail = (0 until 100).map { "line $it" })
        assertEquals(40, ReleaseBuild.lastLines(long).size)
        assertEquals("line 99", ReleaseBuild.lastLines(long).last())
    }

    @Test
    fun aStepLineSaysTypicalOnlyWhenKnown() {
        val s = ReleaseStepView(name = "build", state = "started", elapsed_ms = 5000)
        assertEquals("build: started, 5.0s", ReleaseBuild.stepLine(s))
        assertEquals("build: started, 5.0s of typical 9.0s", ReleaseBuild.stepLine(s.copy(typical_ms = 9000)))
        assertEquals("3m 05s", ReleaseBuild.duration(185_000))
    }

    @Test
    fun theDraftLinkOnlyWhenSet() {
        assertNull(ReleaseBuild.draftLink(view("running")))
        assertNotNull(ReleaseBuild.draftLink(view("ready-draft")))
        assertEquals("Open on GitHub to publish", ReleaseBuild.DRAFT_LABEL)
    }

    @Test
    fun theHistoryMarksThePublicBuild() {
        val g = ReleaseBuild.history(view("public-superseded"))
        assertEquals(listOf("1.1.0", "1.0.0"), g.map { it.version })
        assertEquals(listOf("b4 (public)", "b3", "b2"), g[0].builds.map { it.text })
        assertEquals(listOf(true, false, false), g[0].builds.map { it.isPublic })
    }

    @Test
    fun commandsAndCleanupBodies() {
        val v = view("failed-after-upload")
        val c = ReleaseBuild.command(ReleaseBuild.Action.RerunFailedJobs, v).release!!
        assertEquals("retry", c.action)
        assertEquals("2", c.id)
        val id = "act:release_retry:release/app/scratch/retry/2:7"
        val refused = mason.v1.CommandResult(id = id, error = "GitHub refused the rerun: rate limited")
        assertEquals(2L to "GitHub refused the rerun: rate limited", ReleaseBuild.retryReply(refused))
        val done = mason.v1.CommandResult(id = id, ok = true, json = """{"note":"a new build, build 3"}""")
        assertEquals(2L to "a new build, build 3", ReleaseBuild.retryReply(done))
        assertNull(ReleaseBuild.retryReply(mason.v1.CommandResult(id = "release-start")))
        assertEquals("clear-failed", ReleaseBuild.command(ReleaseBuild.Action.ClearFailed, v).release!!.action)
        assertEquals("hi", ReleaseBuild.notesEdit(v, "hi").release!!.answer)
        assertEquals("force", ReleaseBuild.notesRegenerate(v, true).release!!.plan_action)
        assertEquals("", ReleaseBuild.notesRegenerate(v, false).release!!.plan_action)
        assertEquals("""{"project":"app","train":"scratch"}""", ReleaseBuild.cleanupBody("app", "scratch", false))
        assertEquals("""{"confirm":true,"project":"app","train":"scratch"}""", ReleaseBuild.cleanupBody("app", "scratch", true))
        assertEquals(listOf("b3 v1.1.0-3"), ReleaseBuild.cleanupDrafts("""{"would_delete":[{"train":"scratch","build":3,"tag":"v1.1.0-3"}]}"""))
    }

    @Test
    fun aViewForAnotherBuildIsDropped() {
        val m = MonitorModel()
        m.go(Page.Release(2))
        val v = view("failed-after-upload")
        m.apply(View(release = v.copy(id = 9)))
        assertNull(m.releaseBuild)
        m.apply(View(release = v))
        assertEquals(2L, m.releaseBuild?.id)
    }

    private fun downloadsView(visibility: String): ReleaseView {
        val text = File("../../../schemas/golden/downloads/build-assets.json").readText()
        val parts = Codec.json(text) ?: error("not JSON")
        @Suppress("UNCHECKED_CAST")
        val one = Codec.body(parts.getValue("release") as Map<String, Any?>)
        return Codec.message(one, View::class.java)!!.release!!.copy(visibility = visibility)
    }

    @Test
    fun buildDownloadsReadFromTheGolden() {
        val v = downloadsView("draft")
        assertEquals(ReleaseBuild.DownloadsState.NotPublic, ReleaseBuild.downloadsState(v))
        val d = v.downloads!!
        assertEquals("146 downloads", ReleaseBuild.downloadsLine(d))
        assertEquals(listOf("app.exe · windows · 40", "app.pkg · macos · 106"), d.assets.map(ReleaseBuild::assetLine))
        assertEquals(listOf("Day", "Week", "Month"), ReleaseBuild.downloadBars(d).map { it.start })
        assertEquals(listOf(0.0, 1.0, 1.0), ReleaseBuild.downloadBars(d).map { it.total })
        assertEquals("Week: 6 downloads", ReleaseBuild.downloadBars(d)[1].tip)
        assertEquals(ReleaseBuild.DownloadsState.Shown(false), ReleaseBuild.downloadsState(downloadsView("public")))
        assertEquals(ReleaseBuild.DownloadsState.Shown(true), ReleaseBuild.downloadsState(downloadsView("superseded")))
        assertEquals(ReleaseBuild.DownloadsState.Shown(true), ReleaseBuild.downloadsState(downloadsView("discarded")))
    }

    @Test
    fun downloadsStateHidesWhatHasNoCounts() {
        assertEquals(ReleaseBuild.DownloadsState.Hidden, ReleaseBuild.downloadsState("failed", true))
        assertEquals(ReleaseBuild.DownloadsState.Hidden, ReleaseBuild.downloadsState("public", false))
        assertEquals(ReleaseBuild.DownloadsState.Hidden, ReleaseBuild.downloadsState("draft", false))
        assertEquals("no downloads yet", ReleaseBuild.downloadsLine(mason.v1.BuildDownloads()))
        assertEquals("1 download", ReleaseBuild.downloadsLine(mason.v1.BuildDownloads(total = 1)))
    }
}
