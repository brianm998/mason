// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertDoesNotExist
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.runComposeUiTest
import mason.monitor.*
import mason.v1.HeaderView
import kotlin.test.Test
import kotlin.test.assertEquals

/** The New Project window in four states (#2119), drawn offscreen by Compose's test rule (nothing appears on the screen). */
@OptIn(ExperimentalTestApi::class)
class NewProjectSnapshotTest {
    private val show = """{"session":{"id":7},"ready":true,"brief":{"name":"Trail","summary":"A hiking log","platforms":["iOS"],"host":"local"},
      "assessment":{"placement":"local","blocking":false,"machines":[{"machine":"coordinator","verdict":"can_build_and_test","why":"Xcode is here"}]}}"""
    private val steps = """{"version":1,"why":"before Create","steps":[{"n":1,"step":{"host":"coordinator","run":"touch ~/.config/mason/tokens/gh","why":"token","url":"https://github.com/settings/tokens","check":"file:~/.config/mason/tokens/gh"},"state":"done","note":"","passed":false,"check":{"status":"failed","text":"no such file"}}],"blocking":[1]}"""
    private val tasks = """{"version":1,"tasks":[{"key":"a","title":"Skeleton","body":"b1","after":[]},{"key":"b","title":"Login","body":"b2","after":["a"]}]}"""

    private fun model(s: NewProjectState) = MonitorModel().also {
        it.connected = true
        it.isOwner = true
        it.header = HeaderView(projects = listOf("mason"))
        it.sender = {}
        it.resumeNewProject(7)
        it.setNewProjectForTest(s)
    }

    private val interview get() = NewProjectState(session = 7).applyShow(show.replace("\"ready\":true", "\"ready\":false"))

    @Test fun interviewInProgressShowsTheBriefAndKeepsCreateOff() = runComposeUiTest {
        val s = interview
        val m = model(s)
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { NewProjectColumn(m, s) } }
        onNodeWithTag("new-project-section:Brief").assertIsDisplayed()
        onNodeWithTag("new-project-machine:coordinator").assertIsDisplayed()
        onNodeWithTag("new-project-create").assertIsNotEnabled()
        onNodeWithTag("new-project-why-not").assertTextContains("Waiting for you to confirm the brief in the chat.")
        onNodeWithTag("new-project-brief:name:edit").performClick()
        assertEquals("Change name to ", m.chatComposer.draft)
    }

    @Test fun blockingAssessmentShowsRedReasonAndDisablesCreate() = runComposeUiTest {
        val s = interview.applyShow(
            """{"session":{"id":7},"ready":true,"brief":{"name":"Trail"},"blocked":"no machine can test it",
              "assessment":{"blocking":true,"placement":"local","machines":[{"machine":"coordinator","verdict":"cannot","why":"no Xcode","missing":[{"what":"Xcode","how":"install it"}]}]}}""",
        )
        val m = model(s)
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { NewProjectColumn(m, s) } }
        onNodeWithTag("new-project-blocked").assertTextContains("no machine can test it")
        onNodeWithTag("new-project-create").assertIsNotEnabled()
        onNodeWithTag("new-project-recheck").assertIsEnabled()
    }

    @Test fun instructionsShowAFailedFileCheckAndTheStepButtons() = runComposeUiTest {
        val s = interview.applySteps(NewProjectSteps.parse(steps)!!)
        val m = model(s)
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { NewProjectInstructions(m) {} } }
        onNodeWithTag("instructions-dialog").assertIsDisplayed()
        onNodeWithTag("new-project-step:1:check").assertTextContains("failed: no such file")
        onNodeWithTag("new-project-step:1:open").assertIsDisplayed()
        onNodeWithTag("new-project-step:1:done").assertIsDisplayed()
        onNodeWithTag("new-project-step:1:skip").assertIsDisplayed()
    }

    @Test fun instructionsTitleSaysDoneWhenEveryStepPassed() = runComposeUiTest {
        val s = interview.applySteps(NewProjectSteps.parse(steps.replace("\"passed\":false", "\"passed\":true"))!!)
        val m = model(s)
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { NewProjectInstructions(m) {} } }
        onNodeWithText("Step done").assertIsDisplayed()
    }

    @Test fun starterTasksCanBeExpandedSelectedAndApprovedAfterCreate() = runComposeUiTest {
        var s = interview.applyShow(show).applyTasks(NewProjectTasks.parse(tasks)!!)
            .copy(created = NewProjectCreated("trail", "/r/trail"))
        val m = model(s)
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { NewProjectColumn(m, m.newProject!!) } }
        onNodeWithTag("new-project-created").assertTextContains("Created trail")
        onNodeWithTag("new-project-task:2").assertIsDisplayed()
        onNodeWithTag("new-project-open").assertIsDisplayed()
        onNodeWithTag("new-project-approve-all").assertIsEnabled()
        onNodeWithTag("new-project-approve-selected").assertIsNotEnabled()
        onNodeWithTag("new-project-task:1:expand").performClick()
        onNodeWithTag("new-project-task:1:body").assertTextContains("b1")
        onNodeWithTag("new-project-task:2:select").performClick()
        onNodeWithTag("new-project-approve-selected").assertIsEnabled()
    }

    private val longPrompt = "Build a hiking log.\n\nIt should work offline and sync later.\n\nOpen question: which maps?"

    private fun design(specJson: String) = interview.applyShow(
        """{"session":{"id":7},"ready":true,"mode":"design","brief":{"name":"Trail"},"spec":$specJson}""",
    ).let { if (it.spec?.text == null) it.applySpec(specJson) else it }

    @Test fun designStartShowsTheLargeEditorAndKeepsStartOffWhileEmpty() = runComposeUiTest {
        val m = model(interview)
        var prompt by mutableStateOf("")
        setContent {
            CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) {
                NewProjectStartView(m, NewProjectMode.DESIGN, {}, prompt, { prompt = it })
            }
        }
        onNodeWithText("How do you want to start?").assertIsDisplayed()
        onNodeWithText(NewProjectWords.descriptionHint).assertIsDisplayed()
        onNodeWithTag("new-project-load").assertIsDisplayed()
        onNodeWithTag("new-project-start").assertIsNotEnabled()
        prompt = longPrompt
        waitForIdle()
        onNodeWithTag("new-project-start").assertIsEnabled()
    }

    @Test fun skeletonStartHasNoDescriptionField() = runComposeUiTest {
        val m = model(interview)
        setContent {
            CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) {
                NewProjectStartView(m, NewProjectMode.SKELETON, {}, longPrompt, {})
            }
        }
        onNodeWithTag("new-project-prompt").assertDoesNotExist()
        onNodeWithTag("new-project-load").assertDoesNotExist()
        onNodeWithTag("new-project-start").assertIsEnabled()
    }

    @Test fun specificationShowsEachOfTheFourStates() = runComposeUiTest {
        fun draw(json: String) {
            val s = design(json)
            val m = model(s)
            setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { NewProjectColumn(m, s) } }
        }
        draw("""{"state":"draft","problems":["no milestones"]}""")
        onNodeWithTag("new-project-spec-state").assertTextContains("Draft")
        onNodeWithText("no milestones").assertIsDisplayed()
        onNodeWithTag("new-project-spec-approve").assertIsNotEnabled()
        onNodeWithTag("new-project-why-not").assertTextContains("Approve the specification first")
        onNodeWithTag("new-project-fallback").assertIsEnabled()
        onNodeWithTag("new-project-cancel").assertIsEnabled()
        onNodeWithTag("new-project-section:Starter tasks").assertDoesNotExist()
    }

    @Test fun aProposedSpecShowsItsTextAndApproveIsEnabled() = runComposeUiTest {
        val s = design("""{"state":"proposed","text":"# Trail\n\nA hiking log."}""")
        val m = model(s)
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { NewProjectColumn(m, s) } }
        onNodeWithTag("new-project-spec-state").assertTextContains("Ready for your review")
        onNodeWithTag("new-project-spec-text").assertIsDisplayed()
        onNodeWithTag("new-project-spec-approve").assertIsEnabled()
        onNodeWithTag("new-project-fallback").performClick()
        onNodeWithTag("new-project-fallback-confirm").assertIsDisplayed()
    }

    @Test fun anApprovedSpecEnablesCreateAndAStuckOneShowsItsReason() = runComposeUiTest {
        val s = design("""{"state":"approved"}""")
        val m = model(s)
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { NewProjectColumn(m, s) } }
        onNodeWithTag("new-project-spec-state").assertTextContains("Approved")
        onNodeWithTag("new-project-create").assertIsEnabled()
    }

    @Test fun aStuckSpecShowsTheAgentsReason() = runComposeUiTest {
        val s = design("""{"state":"blocked","why":"needs a decision on maps"}""")
        val m = model(s)
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { NewProjectColumn(m, s) } }
        onNodeWithTag("new-project-spec-state").assertTextContains("Stuck")
        onNodeWithTag("new-project-spec-why").assertTextContains("needs a decision on maps")
    }

    private fun planned(planJson: String) = design("""{"state":"approved"}""")
        .copy(created = NewProjectCreated("trail", "/r/trail")).applyPlan(planJson)

    @Test fun theFiledPlanShowsMilestonesAndProgress() = runComposeUiTest {
        val s = planned("""{"session":9,"state":"filed","tasks":[{"id":10,"title":"Skeleton","milestone":1,"state":"landed"},{"id":11,"title":"Map","milestone":1,"state":"developing"},{"id":12,"title":"Sync","milestone":2}]}""")
        val m = model(s)
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { NewProjectColumn(m, s) } }
        onNodeWithTag("new-project-plan-progress").assertTextContains("Milestone 1: 1 of 2 landed")
        onNodeWithTag("new-project-plan-task:12").assertIsDisplayed()
        onNodeWithTag("new-project-plan-chat").assertIsDisplayed()
        onNodeWithTag("new-project-section:Specification").assertDoesNotExist()
        onNodeWithTag("new-project-section:Starter tasks").assertDoesNotExist()
    }

    @Test fun aFailedPlanShowsItsReasonAndRetry() = runComposeUiTest {
        val s = planned("""{"session":9,"state":"failed","why":"the planner stopped"}""")
        val m = model(s)
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { NewProjectColumn(m, s) } }
        onNodeWithTag("new-project-plan-failed").assertTextContains("the planner stopped")
        onNodeWithTag("new-project-plan-retry").assertIsEnabled()
    }

    @Test fun aPlanStillRunningSaysSo() = runComposeUiTest {
        val s = planned("""{"state":"planning"}""")
        val m = model(s)
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { NewProjectColumn(m, s) } }
        onNodeWithTag("new-project-planning").assertTextContains("Planning from STARTUP.md…")
    }
}
