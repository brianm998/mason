// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.ProjectCard
import mason.v1.ProjectHealth
import mason.v1.ProjectReleaseCard
import mason.v1.StateCount
import mason.v1.TestingPauseState
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue

/** Decision 2889: the Project view's card content, colour and address. */
class ProjectViewTest {
    private fun card(active: Boolean = true, level: String = "ok", configured: Boolean = true, zero: Boolean = false) = ProjectCard(
        project = "mason", active = active,
        health = ProjectHealth(level = level, line = if (level == "ok") "" else "2 tasks failed", open_ = if (level == "ok") "" else "mason://section/failed"),
        counts = listOf(StateCount(state = "developing", count = 3, label = "Developing"), StateCount(state = "failed", count = if (zero) 0 else 2, label = "Failed")),
        release = ProjectReleaseCard(configured = configured, known = true),
    )

    private fun owner() = MonitorModel().also { it.connected = true; it.isOwner = true }

    @Test fun toneForInactiveOkWarnAndError() {
        assertEquals(ProjectCardTone.INACTIVE, ProjectCardTone.of(card(active = false)))
        assertEquals(ProjectCardTone.WARN, ProjectCardTone.of(card(active = false, level = "warn")))
        assertEquals(ProjectCardTone.ERROR, ProjectCardTone.of(card(active = false, level = "error")))
        // The band follows `active`, which the content carries apart from the tone.
        assertEquals(false, ProjectCardContent.of(card(active = false, level = "error"), true).active)
        assertEquals(true, ProjectCardContent.of(card(), true).active)
        assertEquals(ProjectCardTone.OK, ProjectCardTone.of(card()))
        assertEquals(ProjectCardTone.WARN, ProjectCardTone.of(card(level = "warn")))
        assertEquals(ProjectCardTone.ERROR, ProjectCardTone.of(card(level = "error")))
    }

    @Test fun selfLabelHiddenWhenNamedMason() {
        fun label(name: String, self: Boolean) = ProjectCardContent.of(card().copy(project = name, is_self = self), canAct = true).selfLabel
        assertNull(label("mason", true))
        assertNull(label("MASON", true))
        assertEquals("MASON", label("pipeline", true))
        assertNull(label("pipeline", false))
    }

    @Test fun zeroCountsAreHidden() {
        assertEquals(listOf("developing"), ProjectCardContent.of(card(zero = true), true).tiles.map { it.state })
    }

    @Test fun healthLineOnlyForWarnAndError() {
        assertEquals("", ProjectCardContent.of(card(), true).healthLine)
        val e = ProjectCardContent.of(card(level = "error"), true)
        assertEquals("2 tasks failed", e.healthLine)
        assertEquals("mason://section/failed", e.healthOpen)
        assertEquals("2 tasks failed", ProjectCardContent.of(card(active = false, level = "warn"), true).healthLine)
    }

    @Test fun unknownReleaseStateOffersNoSetup() {
        val c = card(configured = false).copy(release = ProjectReleaseCard(known = false))
        val v = ProjectCardContent.of(c, true)
        assertTrue(v.releasesLoading)
        assertFalse(v.setUpReleases)
        assertFalse(ProjectCardContent.of(c.copy(release = null), true).setUpReleases)
    }

    @Test fun setUpReleasesWhenNotConfigured() {
        assertTrue(ProjectCardContent.of(card(configured = false), true).setUpReleases)
        assertFalse(ProjectCardContent.of(card(configured = true), true).setUpReleases)
    }

    @Test fun controlsAreHiddenOnAViewerDevice() {
        val v = ProjectCardContent.of(card(), false)
        assertFalse(v.showExpress)
        assertFalse(v.showPause)
        assertTrue(ProjectCardContent.of(card(), true).showExpress)
    }

    @Test fun expressShowsAnActivePause() {
        val c = card().copy(testing_pause = TestingPauseState(active = true, landed = 31, set_size = 84))
        assertEquals("Resume testing", ProjectCardContent.of(c, true).expressLabel)
    }

    @Test fun pauseAndResumeSendTheExistingCommands() {
        val m = owner()
        val sent = mutableListOf<mason.v1.Command>()
        m.sender = { sent += it }
        m.togglePause("mason", paused = false)
        assertEquals("mason", sent.last().pause?.project)
        assertEquals("all", sent.last().pause?.mode)
        m.togglePause("mason", paused = true)
        assertEquals("mason", sent.last().resume?.project)
    }

    @Test fun titleFiltersAndGoesHomeAndTileOpensTheSection() {
        val m = MonitorModel()
        m.go(Page.Landing)
        m.showProject("mason")
        assertEquals("mason", m.project)
        assertEquals(Page.Home, m.page)
        m.openProjectState("mason", "failed")
        assertEquals(Page.Section("failed"), m.page)
    }

    @Test fun projectsAddressRoundTrips() {
        assertEquals("mason://projects", Page.Projects.url)
        assertEquals(Page.Projects, Page.from("mason://projects"))
        var h = NavHistory().go(Page.Projects)
        assertEquals(Page.Projects, h.current)
        h = h.goBack()
        assertEquals(Page.Home, h.current)
        h = h.goForward()
        assertEquals(Page.Projects, h.current)
    }

    @Test fun thePageSubscribesToTheProjectsView() {
        val m = MonitorModel()
        m.go(Page.Projects)
        assertTrue(mason.v1.ViewKind.PROJECTS in MonitorConnection.subscribeMessage(m).subscribe!!.views)
    }

    @Test fun theButtonHasItsTagAndHint() {
        assertEquals("nav:projects", ProjectCardContent.BUTTON_TAG)
        assertEquals("Project view: every project as a card, with its task counts, releases, health and controls", ProjectCardContent.BUTTON_HINT)
    }

    // Task 3061: the CI card.

    private fun ci(state: String, url: String = "https://github.com/o/r/actions/runs/7") =
        mason.v1.CiStatus(state = state, url = url, sha = "0374173abcdef", line = "CI $state")

    @Test fun ciCardToneIsRedOnlyForRed() {
        for (state in listOf("green", "running", "rerunning", "unknown", "none")) {
            assertFalse(CiCardTone.of(state).redBackground, state)
        }
        assertTrue(CiCardTone.of("red").redBackground)
        assertEquals(CiCardTone.GREEN, CiCardTone.of("green"))
        assertEquals(CiCardTone.RERUNNING, CiCardTone.of("rerunning"))
        assertEquals(CiCardTone.UNKNOWN, CiCardTone.of("something new"))
    }

    @Test fun aWarningCiIsItsOwnToneWithAWord() {
        assertEquals(CiCardTone.WARN, CiCardTone.of("warn"))
        assertFalse(CiCardTone.WARN.redBackground)
        assertEquals("Warning", CiCardContent.of(ci("warn")).word)
        val s = ci("warn").copy(full_state = "warn", full_sha = "a1ad6d7abcdef")
        assertEquals("Full CI: warning a1ad6d7", CiCardContent.of(s).fullLine)
        assertEquals("Full run on a1ad6d7 was red (warning)", CiCardContent.of(s.copy(full_line = "Full run on a1ad6d7 was red")).fullLine)
    }

    @Test fun ciCardLinkIsTheUrlAndAbsentWhenEmpty() {
        val c = CiCardContent.of(ci("red"))
        assertEquals("https://github.com/o/r/actions/runs/7", c.link)
        assertEquals("0374173", c.sha)
        assertEquals("Red", c.word)
        assertNull(CiCardContent.of(ci("green", url = "")).link)
        assertNull(CiCardContent.of(ci("none")).link)
        assertEquals("No CI configured", CiCardContent.of(ci("none")).word)
    }

    @Test fun ciCardCarriesTheFullRunLine() {
        val s = ci("red").copy(
            full_state = "red", full_sha = "a1ad6d7abcdef", full_url = "https://github.com/o/r/actions/runs/9",
            full_since_ms = 1_000_000_000L - 7_200_000L, full_behind = 2, full_running = true,
        )
        val c = CiCardContent.of(s, nowMs = 1_000_000_000L)
        assertEquals("Full CI: red a1ad6d7 2 h ago, 2 behind, another running", c.fullLine)
        assertEquals("https://github.com/o/r/actions/runs/9", c.fullLink)
        assertTrue(c.fullTone.redBackground)
        assertEquals("", CiCardContent.of(ci("green")).fullLine)
        // A settled run is worded by the daemon and is neither red nor green.
        val settled = CiCardContent.of(s.copy(full_state = "settled", full_line = "Full run on a1ad6d7 was red"))
        assertEquals("Full run on a1ad6d7 was red", settled.fullLine)
        assertEquals(CiCardTone.UNKNOWN, settled.fullTone)
    }

    @Test fun ciCardAgeAndCardWithoutCiField() {
        val c = CiCardContent.of(ci("green").copy(since_ms = 1_000_000_000L - 300_000L), nowMs = 1_000_000_000L)
        assertEquals("5 min ago", c.age)
        // A card from a daemon that sends no `ci` reads as no CI, and the project card's tone is untouched.
        val p = ProjectCardContent.of(card(), true)
        assertEquals(CiCardTone.NONE, p.ci.tone)
        assertEquals(ProjectCardTone.OK, p.tone)
    }
}
