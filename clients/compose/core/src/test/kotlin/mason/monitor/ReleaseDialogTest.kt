// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.Command
import mason.v1.CommandResult
import mason.v1.NextBuild
import mason.v1.ReleaseCounts
import mason.v1.SetupState
import mason.v1.TrainReleases
import kotlin.test.*

/** #1701: the Release now dialog and the release-plan picker, as pure rules and through the model. */
class ReleaseDialogTest {
    private val sent = mutableListOf<Command>()

    private fun model(owner: Boolean = true) = MonitorModel().also {
        it.isOwner = owner
        it.project = "app"
        it.sender = { c -> sent += c }
    }

    private fun train(sinceBuild: Int = 2) = TrainReleases(
        name = "app", setup = SetupState.SETUP_CONFIGURED,
        next = NextBuild(default_version = "3.0.4", build = 9),
        counts = ReleaseCounts(since_build = sinceBuild, since_public = 3, in_flight = 2, waiting = 1),
    )

    private fun result(id: String, ok: Boolean = true, json: String = "", error: String = "") = CommandResult(id = id, ok = ok, json = json, error = error)

    @Test
    fun fieldStartsAtDefaultAndBuildIsShown() {
        val m = model()
        m.openReleaseDialog(train())
        assertEquals("3.0.4", m.releaseDialog?.version)
        assertEquals(9L, m.releaseDialog?.build)
    }

    @Test
    fun refusalIsTheDaemonsMessageAndStaleAnswersAreDropped() {
        val m = model()
        m.openReleaseDialog(train())
        m.setReleaseVersion("3.0.2")
        val refused = """{"check":{"version":"3.0.2","ok":false,"rule":"above-last-public","message":"3.0.2 is not above 3.0.3."}}"""
        m.handleReleases(result("release-check:3.0.1", json = refused))
        assertNull(ReleaseDialog.refusalLine(m.releaseDialog!!))
        m.handleReleases(result("release-check:3.0.2", json = refused))
        assertEquals("3.0.2 is not above 3.0.3.", ReleaseDialog.refusalLine(m.releaseDialog!!))
        assertFalse(ReleaseDialog.canBuild(m.releaseDialog!!, true))
        m.setReleaseVersion("3.0.5")
        assertNull(ReleaseDialog.refusalLine(m.releaseDialog!!))
    }

    @Test
    fun buildSendsTheTypedVersionAndAnEmptyBuildAsksFirst() {
        val m = model()
        m.openReleaseDialog(train(sinceBuild = 0))
        m.setReleaseVersion("3.1.0")
        sent.clear()
        m.buildRelease()
        assertTrue(sent.isEmpty())
        assertEquals(true, m.releaseDialog?.confirmEmpty)
        m.buildRelease()
        val r = sent.single().release!!
        assertEquals("start", r.action)
        assertEquals("3.1.0", r.version)
        assertTrue(r.allow_empty)
        assertFalse(r.dry_run)
    }

    @Test
    fun buildWithLandedWorkSendsAtOnce() {
        val m = model()
        m.openReleaseDialog(train())
        sent.clear()
        m.buildRelease()
        val r = sent.single().release!!
        assertEquals("3.0.4", r.version)
        assertFalse(r.allow_empty)
    }

    @Test
    fun dryRunSendsTheFlagAndShowsTheReport() {
        val m = model()
        m.openReleaseDialog(train())
        sent.clear()
        m.dryRunRelease()
        assertTrue(sent.single().release!!.dry_run)
        val json = """{"dry_run":true,"train":"app","version":"3.0.4","build":9,"tag":"v3.0.4-b9","gates":[{"gate":"ci","ok":true}],"missing":["profile"],"note":"Nothing was started."}"""
        m.handleReleases(result(ReleaseDialog.DRY_RUN_ID, json = json))
        val r = m.releaseDialog?.report ?: ""
        assertTrue("v3.0.4-b9" in r && "build 9" in r && "missing: profile" in r && "Dry run" in r, r)
    }

    @Test
    fun viewerCannotSend() {
        val m = model(owner = false)
        m.openReleaseDialog(train())
        sent.clear()
        m.buildRelease()
        m.dryRunRelease()
        assertTrue(sent.isEmpty())
        assertNotNull(ReleaseDialog.disabledReason(false))
    }

    @Test
    fun linesAndSentence() {
        val m = model()
        m.openReleaseDialog(train())
        assertEquals("2 in-flight tasks will miss this build; 1 waiting on a person", ReleaseDialog.missLine(m.releaseDialog!!))
        assertEquals(
            "This makes a private build: TestFlight and a draft on GitHub. Making it public stays with you, on GitHub.",
            ReleaseDialog.sentence(listOf("TestFlight")),
        )
    }

    @Test
    fun planFromThreeTasks() {
        val m = model()
        m.openReleasePlan("app")
        listOf(4L, 5L, 6L).forEach { m.toggleReleasePlanTask(it) }
        m.setReleasePlanAction("ask")
        sent.clear()
        m.createReleasePlan()
        val r = sent.single().release!!
        assertEquals("plan-create", r.action)
        assertEquals(listOf(4L, 5L, 6L), r.tasks)
        assertEquals("ask", r.plan_action)
        assertEquals("When these land, you are asked whether to build.", ReleasePlans.completionSentence("ask"))
        assertEquals("When these land, a private build starts by itself.", ReleasePlans.completionSentence("start"))
    }
}
