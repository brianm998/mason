// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.ComposeUiTest
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.runComposeUiTest
import androidx.compose.ui.unit.dp
import mason.MasonTokens
import mason.monitor.*
import mason.v1.CpuShare
import mason.v1.CpuUsage
import mason.v1.OwnerActionBlock
import mason.v1.OwnerActionItem
import mason.v1.OwnerStep
import mason.v1.PlanView
import mason.v1.ProviderStatus
import mason.v1.TaskDetailView
import mason.v1.TaskRow
import mason.v1.UsageView
import mason.v1.View
import java.io.File
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

/** Task #3778: sections that open in place. Offscreen, on a hand-driven clock. */
@OptIn(ExperimentalTestApi::class)
class DisclosureMotionTest {
    private val on = Motion(enabled = true)
    private val motionless = listOf(Motion(), Motion(enabled = true, reduced = true))
    private val theme = Theme(dark = false, scale = 1.0)

    private fun ComposeUiTest.settle() = repeat(3) { mainClock.advanceTimeByFrame() }
    private fun ComposeUiTest.half() = mainClock.advanceTimeBy(MasonTokens.motionNormal / 2L)
    private fun ComposeUiTest.finish() { settle(); mainClock.advanceTimeBy(MasonTokens.motionNormal + 200L); settle() }

    private fun ComposeUiTest.show(motion: Motion, content: @androidx.compose.runtime.Composable () -> Unit) {
        mainClock.autoAdvance = false
        setContent { CompositionLocalProvider(LocalTheme provides theme, LocalMotion provides motion) { content() } }
        finish()
    }

    /**
     * Starting closed, [toggle] opens and shuts the section whose content [count] counts: it stays
     * composed midway through closing with motion, and goes at once without.
     */
    private fun opensAndShuts(
        content: @androidx.compose.runtime.Composable () -> Unit,
        toggle: ComposeUiTest.() -> Unit,
        count: ComposeUiTest.() -> Int,
    ) {
        for (motion in listOf(on) + motionless) runComposeUiTest {
            show(motion, content)
            assertEquals(0, count(), "$motion closed")
            toggle()
            if (motion.normal == 0) settle() else finish()
            assertTrue(count() > 0, "$motion open")
            toggle()
            settle()
            if (motion.normal != 0) {
                half()
                assertTrue(count() > 0, "$motion closing")
                finish()
            }
            assertEquals(0, count(), "$motion shut")
        }
    }

    private fun ComposeUiTest.tags(tag: String) = onAllNodesWithTag(tag, useUnmergedTree = true).fetchSemanticsNodes().size
    private fun ComposeUiTest.texts(text: String) = onAllNodesWithText(text, substring = true, useUnmergedTree = true).fetchSemanticsNodes().size
    private fun ComposeUiTest.click(tag: String) { onNodeWithTag(tag).performClick() }

    @Test fun aDisclosureGrowsAndShrinks() = runComposeUiTest {
        var open by mutableStateOf(false)
        show(on) {
            Column {
                Disclosure(open) { Box(Modifier.width(50.dp).height(100.dp)) }
                androidx.compose.material3.Text("below")
            }
        }
        fun below() = onNodeWithText("below").getUnclippedBoundsInRoot().top
        val shut = below()
        open = true
        settle()
        half()
        val midway = below()
        finish()
        val full = below()
        assertTrue(midway > shut && midway < full, "$shut < $midway < $full")
        assertEquals(100.dp, full - shut)
        open = false
        finish()
        assertEquals(shut, below())
    }

    @Test fun aSectionThatStartsOpenIsFullAtOnce() = runComposeUiTest {
        mainClock.autoAdvance = false
        setContent {
            CompositionLocalProvider(LocalMotion provides on) {
                Column {
                    Disclosure(true) { Box(Modifier.width(50.dp).height(100.dp)) }
                    androidx.compose.material3.Text("below")
                }
            }
        }
        mainClock.advanceTimeByFrame()
        assertEquals(100.dp, onNodeWithText("below").getUnclippedBoundsInRoot().top)
    }

    @Test fun aPlanGroup() {
        val m = MonitorModel()
        val d = TaskDetailView(plan_view = PlanView(steps = List(20) { "step $it" }, files = listOf("src/one.rs")))
        opensAndShuts({ PlanSection(m, d) }, { onNodeWithText("Files (1)", substring = true).performClick() }) { texts("src/one.rs") }
    }

    @Test fun theCpuMoreRows() {
        val m = MonitorModel(MemoryPreferences())
        m.cpu = CpuUsage(
            busy_permille = 500, cores = 18, sampled_ms = System.currentTimeMillis(),
            shares = (1L..10L).map { CpuShare(task = it, kind = "task", label = "#$it", title = "t$it", project = "mason", permille = 40) },
        )
        opensAndShuts({ CpuSection(m) }, { click("cpu-more") }) { tags("cpu-legend:#10") }
    }

    @Test fun theProvidersUsageDetails() {
        val m = MonitorModel()
        m.connected = true
        m.usage = UsageView(providers = listOf(ProviderStatus(name = "a", label = "A", level = "ok", availability = "accepting")))
        opensAndShuts({ Box(Modifier.width(1000.dp)) { ProvidersPage(m) } }, {
            onNodeWithTag("providers:details:a").performScrollTo()
            settle()
            click("providers:details:a")
        }) { tags("usage:a") }
    }

    @Test fun theApprovalsDetails() {
        val m = MonitorModel()
        val approval = mason.v1.Approval(waiting_for = "Approve?", branch = "mason/t1", review = mason.v1.ReviewView(summary = "ok"))
        opensAndShuts({ ApprovalView(m, 1, approval) }, { click("approval:1:details") }) { texts("Branch mason/t1") }
    }

    @Test fun theOtherActions() {
        val m = MonitorModel()
        m.connected = true
        m.isOwner = true
        val row = TaskRow(id = 1, state = "failed", allowed_actions = listOf("retry", "cancel"))
        opensAndShuts({ ActionButtons(m, row, failedPage = FailedPage.Diagnosing) }, { click("action:1:other-actions") }) {
            tags("action:1:retry") + tags("action:1:cancel")
        }
    }

    @Test fun aDownloadRowsAssets() {
        val text = File("../../../schemas/golden/downloads/tracked-hidden-other.json").readText()
        val m = MonitorModel()
        m.project = "scratch"
        m.downloads = Codec.message(Codec.body(Codec.json(text)!!), View::class.java)!!.downloads!!
        val release = DownloadsRules.groups(m.downloads!!, false).first().rows.first()
        val row = DownloadsRules.releaseId(release.tag)
        opensAndShuts({ DownloadsPage(m) }, {
            onNodeWithTag(row).performScrollTo()
            settle()
            click(row)
        }) { tags(DownloadsRules.assetId(release.assets.first().id)) }
    }

    @Test fun aDoneOwnerActionCard() {
        val m = MonitorModel()
        val d = TaskDetailView(owner_action = listOf(OwnerActionItem(
            name = "TEAM", scope = "var", status = "ticked", ticked = true,
            blocks = listOf(OwnerActionBlock(kind = "command", run = "gh secret set TEAM")),
        )))
        opensAndShuts({ OwnerActionChecklist(m, 5, d) }, { click("owner-action:header:TEAM") }) { tags("owner-action:copy:TEAM:0") }
    }

    @Test fun thePreviousInstructions() {
        val m = MonitorModel()
        m.instructions = InstructionsState(
            task = 1, option = 0, cardHash = "h", question = "q", label = "l", version = 2,
            steps = emptyList(), progress = emptyList(),
            previous = InstructionsState.Previous(1, listOf(OwnerStep(host = "any", why = "the old step"))),
        )
        opensAndShuts({ InstructionsDialog(m) }, { click("instructions-previous") }) { texts("the old step") }
    }

    private fun toolLine(id: Long, input: String) =
        ChatMessage(id = id, role = "tool", text = "tool", tool = ChatTool("Read", input))

    @Test fun aChatToolLine() {
        val m = MonitorModel()
        val session = OwnerSessionTranscript(messages = listOf(toolLine(1, "first\nthe whole input")))
        opensAndShuts(
            { ChatTranscript(m, session, Modifier.fillMaxSize()) },
            { onNodeWithText(ChatRows.toolLine(session.messages[0]), useUnmergedTree = true).performClick() },
        ) { texts("the whole input") }
    }

    @Test fun openingAToolLineAtTheEndLeavesTheViewWhereItIs() {
        for (motion in listOf(on) + motionless) runComposeUiTest {
            val m = MonitorModel()
            val before = (1L..30L).map { ChatMessage(id = it, role = "agent", text = "message $it") }
            var session by mutableStateOf(OwnerSessionTranscript(messages = before + toolLine(99, List(40) { "line $it" }.joinToString("\n"))))
            show(motion) { ChatTranscript(m, session, Modifier.width(600.dp).height(300.dp)) }
            fun top() = onNodeWithTag("chat-tool:99").getUnclippedBoundsInRoot().top
            val shut = top()
            onNodeWithTag("chat-tool:99").performClick()
            finish()
            assertEquals(1, texts("line 39"), "$motion")
            assertEquals(shut, top(), "$motion")
            // A new message is followed again, as before.
            session = session.copy(messages = session.messages + ChatMessage(id = 100, role = "agent", text = "after"))
            finish()
            assertTrue(top() < shut, "$motion: ${top()} < $shut")
        }
    }
}
