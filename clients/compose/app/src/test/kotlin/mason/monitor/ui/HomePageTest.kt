// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.doubleClick
import androidx.compose.ui.test.performMouseInput
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.runComposeUiTest
import androidx.compose.ui.unit.dp
import mason.monitor.LandingCards
import mason.monitor.MonitorModel
import mason.monitor.Page
import mason.monitor.TaskCardGrid
import mason.monitor.TaskCardSize
import mason.v1.*
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull
import kotlin.test.assertTrue

@OptIn(ExperimentalTestApi::class)
class HomePageTest {
    private val theme = Theme(dark = false, scale = 1.0)

    private fun model(questions: Int = 0, developingRows: Int = 0) = MonitorModel().apply {
        connected = true
        home = HomeView(
            status = "Working",
            stages = listOf(SidebarSection(state = "queued", title = "Queued"),
                SidebarSection(state = "developing", title = "Developing",
                    rows = (0 until developingRows).map { TaskRow(id = 100L + it, key = "#${100 + it}", project = "web", title = "Developing task $it", state = "developing") })),
            attention = (1..questions).map { id ->
                AttentionItem(task = TaskRow(id = id.toLong(), project = "web", key = "#$id"),
                    card = DecisionCard(ask = "Which path?", options = listOf(CardOption(label = "Option A"))))
            },
            active = listOf(ActiveModel(task = 10, model = "test model")),
            github = GithubRunList(enabled = true),
            compilation = Compilation(leases = listOf(WaitParty(label = "Standalone command"))),
        )
        landing = LandingView(cards = listOf(
            ProjectLanding(project = "alpha", items = listOf(TaskLanding(task = 20, status = "queued"))),
            ProjectLanding(project = "web", items = listOf(TaskLanding(task = 21, status = "queued"))),
        ))
    }

    @Test fun stagesPrecedeTheGraphAndQuestionsOpenTheirOwnPage() = runComposeUiTest {
        val model = model(questions = 3)
        setContent { CompositionLocalProvider(LocalTheme provides theme) { MainPane(model) } }
        onNodeWithTag("home:question-count").assertTextContains("3 questions need you")
        onNodeWithTag("needs-you:1").assertDoesNotExist()
        onNodeWithTag("card:1").assertDoesNotExist()
        onNodeWithTag("active:header").assertDoesNotExist()
        onNodeWithTag("github:header").assertDoesNotExist()
        onNodeWithText("GitHub").assertDoesNotExist()
        onNodeWithTag("compile:lease:0").assertDoesNotExist()
        onNodeWithText("Commands with no task").assertDoesNotExist()

        fun top(title: String) = onNodeWithTag("section-title:$title").fetchSemanticsNode().positionInRoot.y
        assertTrue(top("Queued") < top("Developing"))
        assertTrue(top("Developing") < top("Task graph"))

        onNodeWithTag("home:needs-you").performClick()
        assertEquals(Page.Section("needs_attention"), model.page)
        onNodeWithTag("card:1").assertExists()
    }

    @Test fun landingPillOpensLandingAndEmptyAttentionHidesTheNotice() = runComposeUiTest {
        val model = model()
        setContent { CompositionLocalProvider(LocalTheme provides theme) { MainPane(model) } }
        onNodeWithTag("home:needs-you").assertDoesNotExist()
        onNodeWithTag("home:question-count").assertDoesNotExist()
        onNodeWithTag("home:open-landing").performClick()
        assertEquals(Page.Landing, model.page)
        onNodeWithTag("landing:cards").assertExists()
        assertNull(model.landingFocus)
    }

    @Test fun projectOpensItsCardInTheScrollableLandingRow() = runComposeUiTest {
        val model = model()
        setContent {
            CompositionLocalProvider(LocalTheme provides theme) {
                Box(Modifier.size(350.dp, 600.dp)) { MainPane(model) }
            }
        }
        onNodeWithTag("home:landing-project:web").performClick()
        assertEquals(Page.Landing, model.page)
        onNodeWithText("web").assertIsDisplayed()
        assertNull(model.landingFocus)
    }

    @Test fun aBatchCardOnHomeOpensItsPageOnDoubleClick() = runComposeUiTest {
        val model = model()
        model.landing = LandingView(cards = listOf(ProjectLanding(project = "web",
            batches = (2L..5L).map { BatchLine(id = it, running = true, card_text = "Running tests", card_progress = 0.4) })))
        setContent { CompositionLocalProvider(LocalTheme provides theme) { MainPane(model) } }
        onNodeWithTag("home:landing-batch:4").assertExists()
        onNodeWithTag("home:landing-batch:5").assertDoesNotExist()
        onNodeWithTag("home:landing-queued:web", useUnmergedTree = true).assertTextContains("0 queued")
        val home = model.page

        onNodeWithTag("home:landing-batch:2").performClick()
        waitForIdle()
        assertEquals(home, model.page, "a single click does nothing")
        // Past the double-click time, so the click above is not the first half of one.
        mainClock.advanceTimeBy(1_000)
        onNodeWithTag("home:landing-batch:2").performMouseInput { doubleClick() }
        waitForIdle()
        assertEquals(LandingCards.batchRoute(2), model.page)
        assertNull(model.landingFocus, "the Landing page was not opened as well")

        model.go(home)
        waitForIdle()
        onNodeWithTag("home:landing-more-batches:web").assertTextContains("+1 more batches").performClick()
        assertEquals(Page.Landing, model.page)
    }

    @Test fun homeStagesRenderTaskCards() = runComposeUiTest {
        val model = model(developingRows = 2)
        setContent { CompositionLocalProvider(LocalTheme provides theme) { MainPane(model) } }
        onNodeWithTag("home:stage-card:developing:100").assertExists()
        onNodeWithTag("home:stage-card:developing:101").assertExists()
        onNodeWithTag("home:stage:developing:toggle").assertExists()
        onNodeWithTag("home:cards:developing:bigger").assertExists()
    }

    @Test fun foldedHomeStageHidesCardsAndSizeButtons() = runComposeUiTest {
        val model = model(developingRows = 2)
        setContent { CompositionLocalProvider(LocalTheme provides theme) { MainPane(model) } }
        onNodeWithTag("home:stage:developing:toggle").performClick()
        onNodeWithTag("home:stage-card:developing:100").assertDoesNotExist()
        onNodeWithTag("home:cards:developing:smaller").assertDoesNotExist()
        onNodeWithTag("home:cards:developing:bigger").assertDoesNotExist()
        onNodeWithTag("section-open:Developing").assertExists()
        assertTrue(!model.isHomeSectionExpanded("developing"))
        onNodeWithTag("home:stage:developing:toggle").performClick()
        onNodeWithTag("home:stage-card:developing:100").assertExists()
    }

    @Test fun homeStageSizeButtonsStepThatStageOnly() = runComposeUiTest {
        val model = model(developingRows = 1)
        // Auto is the default (task #2990) and would show one card at XXL; this case steps fixed sizes from S.
        model.setTaskCardFixed(TaskCardGrid.homeView("developing"), TaskCardSize.S)
        setContent { CompositionLocalProvider(LocalTheme provides theme) { MainPane(model) } }
        val before = onNodeWithTag("home:stage-card:developing:100").fetchSemanticsNode().size.width
        onNodeWithTag("home:cards:developing:bigger").performClick()
        assertTrue(onNodeWithTag("home:stage-card:developing:100").fetchSemanticsNode().size.width > before)
        assertEquals(TaskCardSize.S.stepped(1), model.taskCardSize(TaskCardGrid.homeView("developing"), fallback = TaskCardGrid.HOME_DEFAULT))
        assertEquals(TaskCardSize.M, model.taskCardSize(TaskCardGrid.sectionView("developing"), fallback = TaskCardGrid.SECTION_DEFAULT))
        assertEquals(TaskCardSize.S, model.taskCardSize(TaskCardGrid.homeView("testing"), fallback = TaskCardGrid.HOME_DEFAULT))
    }

    /** #4214: nothing is called empty before the landing view arrived. */
    @Test fun aMissingLandingViewLoadsAndIsNotCalledEmpty() = runComposeUiTest {
        var time = 1_000_000L
        val model = MonitorModel(now = { time })
        time += 2_000
        setContent { CompositionLocalProvider(LocalTheme provides theme) { MainPane(model) } }
        onNodeWithTag("loading:landing").assertExists()
            .assertTextContains("⌛")
            .assertTextContains("Loading Landing for all projects…")
        onNodeWithText("Nothing is landing.").assertDoesNotExist()
        model.apply(View(landing = LandingView()))
        onNodeWithTag("loading:landing").assertDoesNotExist()
        onNodeWithText("Nothing is landing.").assertExists()
    }
}
