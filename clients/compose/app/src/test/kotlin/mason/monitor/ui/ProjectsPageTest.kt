// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertDoesNotExist
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.runComposeUiTest
import mason.monitor.MonitorModel
import mason.monitor.Page
import mason.v1.ProjectCard
import mason.v1.ProjectHealth
import mason.v1.ProjectReleaseCard
import mason.v1.StateCount
import kotlin.test.Test
import kotlin.test.assertEquals

/** Decision 2889: the Project view drawn offscreen by Compose's test rule (nothing appears on the screen). */
@OptIn(ExperimentalTestApi::class)
class ProjectsPageTest {
    private fun card(name: String, active: Boolean, level: String) = ProjectCard(
        project = name, active = active,
        health = ProjectHealth(level = level, line = if (level == "ok") "" else "A thing is wrong", open_ = "mason://landing"),
        counts = listOf(StateCount(state = "developing", count = 2, label = "Developing")),
        release = ProjectReleaseCard(configured = false),
    )

    @Test fun oneCardPerToneDrawsInLightAndDark() {
        for (dark in listOf(false, true)) runComposeUiTest {
            val m = MonitorModel().also { it.connected = true; it.isOwner = true }
            val cards = listOf(card("idle", false, "ok"), card("fine", true, "ok"), card("worry", true, "warn"), card("broken", true, "error"))
            setContent { CompositionLocalProvider(LocalTheme provides Theme(dark, 1.0)) { ProjectCardsGrid(m, cards) } }
            onNodeWithTag("project-card:idle:inactive").assertIsDisplayed()
            onNodeWithTag("project-card:fine:ok").assertIsDisplayed()
            onNodeWithTag("project-card:worry:warn").assertIsDisplayed()
            onNodeWithTag("project-card:broken:error").assertIsDisplayed()
            onNodeWithTag("project-card:health:worry").assertIsDisplayed()
        }
    }

    @Test fun titleAndTileClicksNavigate() = runComposeUiTest {
        val m = MonitorModel().also { it.connected = true; it.isOwner = true; it.go(Page.Landing) }
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { ProjectCardsGrid(m, listOf(card("mason", true, "ok"))) } }
        onNodeWithTag("project-card:tile:mason:developing").performClick()
        assertEquals(Page.Section("developing"), m.page)
        onNodeWithTag("project-card:title:mason").performClick()
        assertEquals(Page.Home, m.page)
    }

    @Test fun theTopBarButtonOpensTheProjectView() = runComposeUiTest {
        val m = MonitorModel()
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { ProjectViewButton(m) } }
        onNodeWithTag("nav:projects").performClick()
        assertEquals(Page.Projects, m.page)
    }

    /** Task 3061: each CI state draws a card tagged by its tone; the link shows only when the run has an address. */
    @Test fun ciCardDrawsForEachStateAndLinksOnlyWithAnUrl() = runComposeUiTest {
        val m = MonitorModel().also { it.connected = true; it.isOwner = true }
        val states = listOf("green", "running", "red", "rerunning", "unknown", "none")
        val cards = states.map { s ->
            card("p-$s", true, "ok").copy(ci = mason.v1.CiStatus(state = s, sha = "0374173abcdef", url = if (s == "green" || s == "none") "" else "https://github.com/o/r/actions/runs/7"))
        }
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { ProjectCardsGrid(m, cards) } }
        for (s in states) onNodeWithTag("project-card:ci:p-$s:$s").assertIsDisplayed()
        onNodeWithTag("project-card:ci-link:p-red").assertIsDisplayed()
        onNodeWithTag("project-card:ci-link:p-green").assertDoesNotExist()
        onNodeWithTag("project-card:ci-link:p-none").assertDoesNotExist()
    }
}
