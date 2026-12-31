// SPDX-License-Identifier: GPL-3.0-or-later
package mason.android

import mason.android.ui.phoneProjects
import mason.monitor.MonitorModel
import mason.monitor.ProjectCardTone
import mason.monitor.ProblemControl
import mason.monitor.problemControl
import mason.v1.*
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull
import kotlin.test.assertTrue

/** Task #3206: the phone's read-only Projects page, worked out without a device. */
class PhoneProjectsTest {
    private fun card(name: String, self: Boolean = false, active: Boolean = true, level: String = "ok", configured: Boolean = true, counts: List<StateCount> = emptyList()) =
        ProjectCard(project = name, is_self = self, active = active, health = ProjectHealth(level = level), counts = counts, release = ProjectReleaseCard(configured = configured, known = true))

    private fun model(vararg cards: ProjectCard) = MonitorModel().also {
        it.connected = true; it.isOwner = true
        it.projectCards = ProjectsView(cards = cards.toList())
    }

    @Test fun everyProjectGetsACardSelfFirst() {
        val cs = listOf(card("mason", self = true), card("b", level = "warn"), card("c", active = false))
        val got = phoneProjects(model(*cs.toTypedArray()))
        assertEquals(listOf("mason", "b", "c"), got.map { it.content.project })
        assertEquals(cs.map { ProjectCardTone.of(it) }, got.map { it.content.tone })
    }

    @Test fun selfProjectNamedMasonTitleIsTheName() {
        assertEquals("mason", phoneProjects(model(card("mason", self = true))).single().title)
        assertEquals("pipeline · MASON", phoneProjects(model(card("pipeline", self = true))).single().title)
    }

    @Test fun onlyStatesWithACountBecomeTiles() {
        val zero = card("a", counts = listOf(StateCount(state = "failed", count = 0), StateCount(state = "developing", count = 4)))
        assertEquals(listOf("developing"), phoneProjects(model(zero)).single().content.tiles.map { it.state })
        val many = card("b", counts = (1..10).map { StateCount(state = "s$it", count = 1000 + it, label = "State $it") })
        assertEquals(10, phoneProjects(model(many)).single().content.tiles.size)
    }

    @Test fun readOnlyHasNoControls() {
        val p = phoneProjects(model(card("a", configured = false))).single()
        assertTrue(p.controls.isEmpty())
        assertEquals("Not set up", p.releasesNote)
        assertNull(phoneProjects(model(card("a"))).single().releasesNote)
        val noCi = phoneProjects(model(card("a").copy(ci = CiStatus(state = "none", setup = CiSetup.CI_SETUP_NONE)))).single()
        assertEquals("Not set up", noCi.ciNote)
        assertTrue(noCi.controls.isEmpty())
        assertNull(phoneProjects(model(card("a"))).single().ciNote)
    }

    @Test fun unknownReleaseStateShowsNoNotSetUpNote() {
        val c = card("a", configured = false).copy(release = ProjectReleaseCard(known = false))
        assertNull(phoneProjects(model(c)).single().releasesNote)
    }

    @Test fun flakyTestsShowAsAWarningBesideAGreenCi() {
        val c = card("a").copy(ci = CiStatus(state = "green"), develop_flaky = FlakyTests(line = "1 flaky test being fixed on develop (#7)"))
        val got = phoneProjects(model(c)).single().content
        assertEquals("\u26A0\uFE0E 1 flaky test being fixed on develop (#7)", got.flaky?.line)
        assertEquals("Main tests green", got.mainGreen)
        assertEquals(ProjectCardTone.OK, got.tone)
        val page = java.io.File("src/main/kotlin/mason/android/ui/PhoneProjects.kt").readText()
        assertTrue("PhoneFlakyLine(f.line, \"project-card:flaky:" in page)
        assertTrue("PhoneFlakySheet(it," in page)
    }

    @Test fun placementLineShowsWhenKnown() {
        val m = model(card("a"), card("b"))
        m.header = HeaderView(project_placements = listOf(ProjectPlacement(project = "a", placement = Placement(mode = "favor-remote", source = "project"))))
        val got = phoneProjects(m)
        assertEquals("favor-remote, from the project", got[0].runsOn)
        assertNull(got[1].runsOn)
    }

    @Test fun problemRowsShowFixAndMakeFixes() {
        val health = ProjectHealth(level = "error", line = "two things", problems = listOf(
            ProjectProblem(key = "a", line = "A is red", fix_state = "none"),
            ProjectProblem(key = "b", line = "B is red", fix_state = "ready", diagnosis_id = 5),
            ProjectProblem(key = "c", line = "C is red", fix_state = "diagnosing", diagnosis_id = 6),
            ProjectProblem(key = "d", line = "D is red", fix_state = "fixing", fix_task = 40),
        ))
        val m = model(card("mason", level = "error").copy(health = health))
        val c = phoneProjects(m).single().content
        assertEquals(listOf("Fix", "Make fixes", "Diagnosing…", "Fixing: #40"), c.problems.map { m.problemControl("mason", it).label })
        assertTrue(m.problemControl("mason", c.problems[1]) == ProblemControl.MakeFixes(5))
        // With no problems the single health line stays.
        val plain = phoneProjects(model(card("x", level = "error").copy(health = ProjectHealth(level = "error", line = "one line")))).single().content
        assertTrue(plain.problems.isEmpty())
        assertEquals("one line", plain.healthLine)
    }
}
