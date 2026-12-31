// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.height
import androidx.compose.ui.unit.width
import mason.v1.HeaderView
import mason.v1.Placement
import mason.v1.ProjectPlacement
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.doubleClick
import androidx.compose.ui.test.click
import androidx.compose.ui.test.runComposeUiTest
import mason.monitor.MonitorModel
import mason.monitor.Page
import mason.v1.ProjectCard
import mason.v1.ProjectHealth
import mason.v1.ProjectProblem
import mason.v1.Command
import mason.v1.View
import mason.v1.DiagnosisView
import mason.monitor.openProblemSheet
import mason.v1.ProjectReleaseCard
import mason.v1.StateCount
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

/** Decision 2889: the Project view drawn offscreen by Compose's test rule (nothing appears on the screen). */
@OptIn(ExperimentalTestApi::class)
class ProjectsPageTest {
    private fun card(name: String, active: Boolean, level: String) = ProjectCard(
        project = name, active = active,
        health = ProjectHealth(level = level, line = if (level == "ok") "" else "A thing is wrong", open_ = "mason://landing"),
        counts = listOf(StateCount(state = "developing", count = 2, label = "Developing")),
        release = ProjectReleaseCard(configured = false, known = true),
    )

    @androidx.compose.runtime.Composable
    private fun ProjectCardCompose(m: MonitorModel, c: ProjectCard, w: androidx.compose.ui.unit.Dp = 360.dp) = ProjectCardView(m, c, w)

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

    @Test fun selfProjectNamedMasonShowsNameOnce() = runComposeUiTest {
        val m = MonitorModel().also { it.connected = true; it.isOwner = true }
        val self = card("mason", true, "ok").copy(is_self = true)
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { ProjectCardsGrid(m, listOf(self)) } }
        onNodeWithTag("project-card:title:mason").assertIsDisplayed()
        onAllNodesWithText("MASON", useUnmergedTree = true).assertCountEquals(0)
    }

    @Test fun titleAndTileClicksNavigate() = runComposeUiTest {
        val m = MonitorModel().also { it.connected = true; it.isOwner = true; it.go(Page.Landing) }
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { ProjectCardsGrid(m, listOf(card("mason", true, "ok"))) } }
        onNodeWithTag("project-card:tile:mason:developing").performClick()
        assertEquals(Page.Section("developing"), m.page)
        onNodeWithTag("project-card:title:mason").performClick()
        assertEquals(Page.Home, m.page)
    }

    @Test fun doubleClickOnACardFiltersToItsProjectAndGoesHome() = runComposeUiTest {
        val m = MonitorModel().also { it.connected = true; it.isOwner = true; it.go(Page.Landing) }
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { ProjectCardsGrid(m, listOf(card("mason", true, "ok"))) } }
        onNodeWithTag("project-card:mason:ok").performTouchInput { doubleClick(topLeft + androidx.compose.ui.geometry.Offset(4f, 4f)) }
        assertEquals("mason", m.project)
        assertEquals(Page.Home, m.page)
    }

    @Test fun innerButtonsStillTakeOneClick() = runComposeUiTest {
        val m = MonitorModel().also { it.connected = true; it.isOwner = true; it.go(Page.Landing) }
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { ProjectCardsGrid(m, listOf(card("mason", true, "ok"))) } }
        onNodeWithTag("project-card:mason:ok").performTouchInput { click(topLeft + androidx.compose.ui.geometry.Offset(4f, 4f)) }
        assertEquals(Page.Landing, m.page)
        onNodeWithTag("project-card:tile:mason:developing").performClick()
        assertEquals(Page.Section("developing"), m.page)
    }

    @Test fun theTopBarButtonOpensTheProjectView() = runComposeUiTest {
        val m = MonitorModel()
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { TopBar(m) } }
        onAllNodesWithTag("nav:projects").assertCountEquals(1)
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
        onNodeWithTag("project-card:setup-ci:p-none").assertDoesNotExist()
    }

    @Test fun flakyAndConfirmingLinesShowAndTheFlakyOneOpensTheList() = runComposeUiTest {
        val m = MonitorModel().also { it.connected = true; it.isOwner = true }
        val c = card("mason", true, "ok").copy(
            ci = mason.v1.CiStatus(state = "green"), develop_confirming = "1 fixed test being confirmed on develop",
            develop_flaky = mason.v1.FlakyTests(line = "1 flaky test being fixed on develop (#7)", tests = listOf(
                mason.v1.FlakyTest(suite = "cargo-workspace", test = "it::slow", flakes = 2, fix_task = 7, fix_state = "developing", cause = "race"),
            )),
        )
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { ProjectCardsGrid(m, listOf(c)) } }
        onNodeWithTag("project-card:main-green:mason").assertIsDisplayed()
        onNodeWithTag("project-card:confirming:mason").assertIsDisplayed()
        onNodeWithTag("project-card:mason:ok").assertIsDisplayed()
        onNodeWithTag("flaky:list").assertDoesNotExist()
        onNodeWithTag("project-card:flaky:mason").performClick()
        onNodeWithTag("flaky:list").assertIsDisplayed()
        onAllNodesWithText("Race in the code", useUnmergedTree = true).assertCountEquals(1)
        onNodeWithTag("flaky:fix:7").performClick()
        assertEquals(Page.Task(7), m.page)
    }

    @Test fun noCiOffersSetUpAndSettingUpOffersTheChat() = runComposeUiTest {
        val m = MonitorModel().also { it.connected = true; it.isOwner = true }
        val sent = mutableListOf<Command>()
        m.sender = { sent += it }
        fun ci(setup: mason.v1.CiSetup) = mason.v1.CiStatus(state = "none", setup = setup)
        val cards = listOf(
            card("bare", true, "ok").copy(ci = ci(mason.v1.CiSetup.CI_SETUP_NONE)),
            card("busy", true, "ok").copy(ci = ci(mason.v1.CiSetup.CI_SETUP_SETTING_UP)),
        )
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { ProjectCardsGrid(m, cards) } }
        onNodeWithTag("project-card:setup-ci-open:busy").assertIsDisplayed()
        onNodeWithTag("project-card:setup-ci:busy").assertDoesNotExist()
        onNodeWithTag("project-card:setup-ci-open:bare").assertDoesNotExist()
        onAllNodesWithText("Setting up", useUnmergedTree = true).assertCountEquals(1)
        onNodeWithTag("project-card:setup-ci:bare").performClick()
        onNodeWithTag("ci-setup-yes").performClick()
        assertEquals("bare", sent.single().ci_setup?.project)
    }

    private fun ownerModel(mode: String = "remote") = MonitorModel().also {
        it.connected = true; it.isOwner = true
        it.header = HeaderView(project_placements = listOf(
            ProjectPlacement(project = "mason", placement = Placement(mode = mode, source = "project", own = true, settable = true)),
        ))
    }

    /** The band: Runs on at the top, the pills under it, Pause bottom left and Express bottom right. */
    @Test fun bottomBandPlacesParts() = runComposeUiTest {
        val m = ownerModel()
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { ProjectCardCompose(m, card("mason", true, "ok")) } }
        val pause = onNodeWithTag("project-card:pause:mason").getBoundsInRoot()
        val express = onNodeWithTag("express:mason").getBoundsInRoot()
        val pill = onNodeWithTag("placement:project:mason:local").getBoundsInRoot()
        val text = onNodeWithTag("placement:project:mason:text").getBoundsInRoot()
        val cardB = onNodeWithTag("project-card:mason:ok").getBoundsInRoot()
        assertTrue(pause.left < cardB.left + 40.dp, "pause at the left: $pause $cardB")
        assertTrue(express.right > cardB.right - 40.dp, "express at the right: $express $cardB")
        assertTrue(pause.top >= pill.bottom && express.top >= pill.bottom, "buttons below the pills")
        assertTrue(pill.left <= text.left || pill.left < cardB.left + 40.dp, "pills start at the left edge")
        assertTrue(pill.top >= text.top, "pills are under the text")
    }

    @Test fun placementTextWrapsByWords() = runComposeUiTest {
        val m = ownerModel()
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { ProjectCardCompose(m, card("mason", true, "ok"), 200.dp) } }
        val t = onNodeWithTag("placement:project:mason:text").getBoundsInRoot()
        assertTrue(t.height.value <= 2 * 24f, "at most two lines: ${t.height}")
        assertTrue(t.width.value > 60f, "wider than one word: ${t.width}")
    }

    @Test fun manyTilesStayInsideTheCard() = runComposeUiTest {
        val m = ownerModel()
        val names = (1..12).map { "state$it" }
        val c = card("mason", true, "ok").copy(counts = names.map { StateCount(state = it, count = 10, label = it) })
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { ProjectCardCompose(m, c, 200.dp) } }
        val cardB = onNodeWithTag("project-card:mason:ok").getBoundsInRoot()
        val tiles = names.map { onNodeWithTag("project-card:tile:mason:$it").getBoundsInRoot() }
        assertTrue(tiles.all { it.right <= cardB.right }, "tiles inside the card")
        assertTrue(tiles.map { it.top }.distinct().size > 1, "more than one tile row")
    }

    private fun problem(key: String, state: String, diagnosis: Long = 0, task: Long = 0, started: Long = 0) = ProjectProblem(
        kind = "failed_task", key = key, line = "line $key", open_ = "mason://task/1", fix_state = state,
        diagnosis_id = diagnosis, fix_task = task, started_ms = started,
    )

    private fun cardWith(vararg ps: ProjectProblem) = card("mason", true, "error").copy(
        health = ProjectHealth(level = "error", line = "single line", open_ = "mason://landing", problems = ps.toList()),
    )

    @Test fun eachFixStateMapsToItsControl() = runComposeUiTest {
        val m = ownerModel()
        val c = cardWith(
            problem("a", "none"), problem("b", "diagnosing", diagnosis = 12, started = 1),
            problem("c", "ready", diagnosis = 13), problem("d", "fixing", task = 99),
        )
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { ProjectCardsGrid(m, listOf(c)) } }
        onNodeWithTag("problem:mason:a:fix").assertIsDisplayed()
        onNodeWithTag("problem:mason:b:link").assertIsDisplayed()
        onNodeWithTag("problem:mason:c:make-fixes").assertIsDisplayed()
        onNodeWithTag("problem:mason:d:link").assertIsDisplayed()
        onAllNodesWithText("Fixing: #99", useUnmergedTree = true).assertCountEquals(1)
        onAllNodesWithText("Make fixes", useUnmergedTree = true).assertCountEquals(1)
        onAllNodesWithText("Fix", useUnmergedTree = true).assertCountEquals(1)
        onNodeWithTag("project-card:health:mason").assertDoesNotExist()
        onNodeWithTag("problem:mason:b:link").performClick()
        assertEquals(Page.Diagnosis("12"), m.page)
        onNodeWithTag("problem:mason:d:link").performClick()
        assertEquals(Page.Task(99), m.page)
        val sent = mutableListOf<Command>()
        m.sender = { sent += it }
        onNodeWithTag("problem:mason:a:fix").performClick()
        assertEquals("/projects/mason/problems/a/diagnose", sent.single().raw!!.path)
        // Pressed: it reads as Diagnosing… until a view says otherwise.
        onNodeWithTag("problem:mason:a:fix").assertDoesNotExist()
    }

    @Test fun emptyProblemsFallsBackToHealthLine() = runComposeUiTest {
        val m = ownerModel()
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { ProjectCardsGrid(m, listOf(cardWith())) } }
        onNodeWithTag("project-card:health:mason").assertIsDisplayed()
        onAllNodesWithText("single line", useUnmergedTree = true).assertCountEquals(1)
        onAllNodesWithText("Fix", useUnmergedTree = true).assertCountEquals(0)
    }

    @Test fun fixOptionPostsTheChosenRoute() = runComposeUiTest {
        val m = ownerModel()
        val sent = mutableListOf<Command>()
        m.sender = { sent += it }
        m.projectCards = mason.v1.ProjectsView(cards = listOf(cardWith(problem("c", "ready", diagnosis = 13))))
        val json = """{"ask":"Fix it?","why":"because","options":[{"label":"Change the code","recommended":true,
            "action":{"action":"fix","route_hint":"deep","parts":[{"title":"Part one","plan":"p","files":["a.rs"]}]}}],
            "route_models":{"deep":"Sonnet","strong":"Opus"}}"""
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { ProjectCardsGrid(m, m.projectCards!!.cards) } }
        onNodeWithTag("problem:mason:c:make-fixes").performClick()
        m.apply(View(diagnosis = DiagnosisView(id = "13", state = "ready", card = json)))
        waitForIdle()
        assertTrue(onAllNodesWithText("Fix now: standard agents (recommended) · Sonnet", useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty())
        assertTrue(onAllNodesWithText("Fix now: strongest agent · Opus", useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty())
        assertTrue(onAllNodesWithText("File tasks · waits in the pipeline queue", useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty())
        onAllNodesWithTag("problem-sheet:route:0:strong").onFirst().performClick()
        val raw = sent.last().raw!!
        assertEquals("/projects/mason/problems/c/answer", raw.path)
        assertEquals("""{"option":1,"route":"strong"}""", raw.json)
    }
}
