// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.runComposeUiTest
import androidx.compose.ui.unit.dp
import mason.monitor.MonitorModel
import mason.monitor.Page
import mason.v1.*
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull
import kotlin.test.assertTrue

@OptIn(ExperimentalTestApi::class)
class HomePageTest {
    private val theme = Theme(dark = false, scale = 1.0)

    private fun model(questions: Int = 0) = MonitorModel().apply {
        connected = true
        home = HomeView(
            status = "Working",
            stages = listOf(SidebarSection(state = "queued", title = "Queued"),
                SidebarSection(state = "developing", title = "Developing")),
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
}
