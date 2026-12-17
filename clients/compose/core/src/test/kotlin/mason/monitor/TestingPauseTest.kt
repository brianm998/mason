// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.ImportantTask
import mason.v1.LandingView
import mason.v1.ProjectLanding
import mason.v1.TestingPauseOption
import mason.v1.TestingPauseOptionsView
import mason.v1.TestingPauseState
import mason.v1.View
import mason.v1.ViewKind
import java.time.ZoneId
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

/** #2816: the testing pause dialog model, its request, and the banner text, from fixtures (no timing). */
class TestingPauseTest {
    private val utc = ZoneId.of("UTC")

    private fun options(maxHours: Int = 24, active: Boolean = false) = TestingPauseOptionsView(
        project = "mason",
        max_hours = maxHours,
        active = active,
        options = listOf(
            TestingPauseOption("waiting", 31, listOf(ImportantTask(7, "#7", "Fix 7", "urgent"), ImportantTask(9, "#9", "Fix 9", "fixes a red at the base"))),
            TestingPauseOption("waiting_and_testing", 84, listOf(ImportantTask(7, "#7", "Fix 7", "urgent"))),
            TestingPauseOption("until_empty", 31),
        ),
    )

    private fun owner() = MonitorModel().also { it.connected = true; it.isOwner = true }

    @Test fun dialogDefaultsAndCounts() {
        var d = TestingPauseDialog("mason")
        assertEquals("Pause testing for mason while its queue lands?", d.title)
        assertEquals("landing", d.scope)
        assertEquals("waiting", d.setKind)
        assertEquals(32, d.batchSize)
        assertEquals(24, d.hours)
        assertEquals("loading…", d.summary("waiting"))
        assertNotNull(d.blocker)
        d = d.copy(options = options())
        assertEquals("31 tasks, 2 important", d.summary("waiting"))
        assertEquals("31 tasks", d.summary("until_empty"))
        assertEquals(84, d.count("waiting_and_testing"))
        assertEquals(listOf("#7 Fix 7 (urgent)", "#9 Fix 9 (fixes a red at the base)"), d.importantLines("waiting"))
        assertNull(d.blocker)
        assertTrue(d.cost.contains("lint and build"))
    }

    @Test fun confirmIsBlockedOnNothingOrAnActivePause() {
        val d = TestingPauseDialog("mason", options = options())
        assertEquals("A testing pause is already on", d.copy(options = options(active = true)).blocker)
        val empty = options().copy(options = listOf(TestingPauseOption("waiting", 0)))
        assertEquals("Nothing is in that set", d.copy(options = empty).blocker)
    }

    @Test fun requestBodyForEachOptionSet() {
        for (scope in listOf("landing", "all")) for (set in listOf("waiting", "waiting_and_testing", "until_empty")) {
            val d = TestingPauseDialog("mason", scope = scope, setKind = set, batchSize = 16, hours = 8)
            assertEquals("""{"batch_size":16,"hours":8,"reason":"started from the monitor","scope":"$scope","set":"$set"}""", d.requestJson)
        }
    }

    @Test fun hourChoicesStayUnderTheDaemonsLimit() {
        assertEquals(listOf(1, 2, 4), TestingPauseDialog("mason", options = options(maxHours = 4)).hourChoices)
        assertEquals(TestingPauseDialog.HOUR_CHOICES, TestingPauseDialog("mason").hourChoices)
    }

    @Test fun bannerTextFromState() {
        val start = 1_800_000_000_000L // 2027-01-15 08:00 UTC
        val s = TestingPauseState(active = true, scope = "landing", set_size = 84, landed = 31, started_at = start, expires_at = start + 24 * 3_600_000)
        val now = start + 3_600_000
        assertEquals("Testing paused: 31 of 84 landed, lint and build only, since 08:00, ends by 08:00 tomorrow", TestingPauseText.banner(s, now, utc))
        assertTrue(TestingPauseText.banner(s.copy(scope = "all"), now, utc).contains("no tests"))
        assertEquals("08:00 yesterday", TestingPauseText.whenText(start, start + 24 * 3_600_000, utc))
    }

    private fun withCards(m: MonitorModel, offer: Boolean, active: Boolean) {
        val pause = if (active) TestingPauseState(active = true, scope = "landing", set_size = 4, landed = 1, started_at = 1_800_000_000_000L, expires_at = 1_800_086_400_000L) else null
        m.apply(View(landing = LandingView(cards = listOf(ProjectLanding(project = "mason", offer_testing_pause = offer, testing_pause = pause)))))
    }

    @Test fun buttonShowsForOwnersWhereOfferedOrAlwaysAndNeverDuringAPause() {
        val m = owner()
        withCards(m, offer = false, active = false)
        val c = m.landingCard("mason")!!
        assertFalse(m.canTestingPause(c))
        assertTrue(m.canTestingPause(c, always = true))
        withCards(m, offer = true, active = false)
        assertTrue(m.canTestingPause(m.landingCard("mason")!!))
        withCards(m, offer = true, active = true)
        assertFalse(m.canTestingPause(m.landingCard("mason")!!, always = true))
        assertEquals(1, m.testingPauseBanners(1_800_000_000_000L, utc).size)
        m.isOwner = false
        withCards(m, offer = true, active = false)
        assertFalse(m.canTestingPause(m.landingCard("mason")!!, always = true))
    }

    @Test fun dialogSubscribesToItsOptionsAndConfirmSendsTheRequest() {
        val m = owner()
        val sent = mutableListOf<mason.v1.Command>()
        m.sender = { sent += it }
        m.askTestingPause("mason")
        val sub = MonitorConnection.subscribeMessage(m).subscribe!!
        assertTrue(ViewKind.TESTING_PAUSE_OPTIONS in sub.views)
        assertEquals(listOf("mason"), sub.projects)
        m.confirmTestingPause()
        assertTrue(sent.isEmpty(), "nothing to confirm before the daemon answers")
        m.apply(View(testing_pause_options = options()))
        assertEquals(31, m.testingPauseAsk!!.count("waiting"))
        m.testingPauseAsk = m.testingPauseAsk!!.copy(scope = "all", setKind = "until_empty")
        m.confirmTestingPause()
        assertNull(m.testingPauseAsk)
        val raw = sent.single().raw!!
        assertEquals("POST", raw.method)
        assertEquals("/projects/mason/testing-pause", raw.path)
        assertTrue(raw.json.contains(""""scope":"all"""") && raw.json.contains(""""set":"until_empty""""))
        assertFalse(ViewKind.TESTING_PAUSE_OPTIONS in MonitorConnection.subscribeMessage(m).subscribe!!.views)
    }

    @Test fun endingThePauseAsksFirstThenSendsDelete() {
        val m = owner()
        val sent = mutableListOf<mason.v1.Command>()
        m.sender = { sent += it }
        m.askEndTestingPause("mason")
        assertTrue(sent.isEmpty())
        m.confirmEndTestingPause()
        val raw = sent.single().raw!!
        assertEquals("DELETE", raw.method)
        assertEquals("/projects/mason/testing-pause", raw.path)
    }
}
