// SPDX-License-Identifier: GPL-3.0-or-later
package mason.android

import mason.android.ui.phoneProjects
import mason.monitor.MonitorModel
import mason.monitor.ProjectCardTone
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
    }

    @Test fun unknownReleaseStateShowsNoNotSetUpNote() {
        val c = card("a", configured = false).copy(release = ProjectReleaseCard(known = false))
        assertNull(phoneProjects(model(c)).single().releasesNote)
    }

    @Test fun placementLineShowsWhenKnown() {
        val m = model(card("a"), card("b"))
        m.header = HeaderView(project_placements = listOf(ProjectPlacement(project = "a", placement = Placement(mode = "favor-remote", source = "project"))))
        val got = phoneProjects(m)
        assertEquals("favor-remote, from the project", got[0].runsOn)
        assertNull(got[1].runsOn)
    }
}
