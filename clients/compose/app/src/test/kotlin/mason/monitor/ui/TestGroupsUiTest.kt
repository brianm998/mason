// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.toPixelMap
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.ComposeUiTest
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.runComposeUiTest
import androidx.compose.ui.test.runDesktopComposeUiTest
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import mason.monitor.MemoryPreferences
import mason.monitor.MonitorModel
import mason.monitor.ProjectCardContent
import mason.monitor.SettingsSnapshot
import mason.monitor.TestGroups
import mason.v1.BatchStep
import mason.v1.BatchSuiteRun
import mason.v1.CiStatus
import mason.v1.Command
import mason.v1.ProjectCard
import mason.v1.RedTest
import java.awt.image.BufferedImage
import java.io.File
import javax.imageio.ImageIO
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

/**
 * The "Test groups" section and the warning-yellow states, drawn offscreen by Compose's test rule
 * (nothing appears on the screen). Set `MASON_SHOT_DIR` to keep the pictures.
 */
@OptIn(ExperimentalTestApi::class)
class TestGroupsUiTest {
    private val answer = """{"project":"web","test_groups":{"groups":[{"name":"fast","up_to_s":1.0,"steps":["develop","testing","nightly"],"on_red":"red"},{"name":"medium","up_to_s":20.0,"steps":["testing","nightly"],"on_red":"red"},{"name":"slow","up_to_s":null,"steps":["nightly"],"on_red":"warn"}],"summary":{"times":[{"group":"fast","suite":"cargo-workspace","tests":2900,"total_ms":900000,"wall_ms":113000},{"group":"medium","suite":"cargo-workspace","tests":412,"total_ms":2000000,"wall_ms":250000},{"group":"slow","suite":"exit-scripts","tests":1,"total_ms":45000,"wall_ms":45000}],"unmeasured":17}},"catalogue":{"caller":{"owner":true,"paired":false},"sections":[]}}"""

    private fun model(json: String, owner: Boolean = true, sent: MutableList<Command> = mutableListOf()) =
        MonitorModel(MemoryPreferences()).also {
            it.project = "web"
            it.isOwner = owner
            it.sender = { c -> sent += c }
            it.settings = SettingsSnapshot.parse(json)
        }

    private fun ComposeUiTest.show(dark: Boolean, width: Dp, content: @androidx.compose.runtime.Composable ColumnScope.() -> Unit) {
        val theme = Theme(dark, 1.0)
        setContent {
            CompositionLocalProvider(LocalTheme provides theme) {
                MaterialTheme(colorScheme = if (dark) darkColorScheme() else lightColorScheme()) {
                    androidx.compose.material3.Surface(color = theme.background, contentColor = theme.text) {
                        Column(Modifier.width(width).wrapContentHeight().testTag("root").verticalScroll(rememberScrollState()).padding(theme.spacing), verticalArrangement = androidx.compose.foundation.layout.Arrangement.spacedBy(theme.spacing), content = content)
                    }
                }
            }
        }
    }

    private fun ComposeUiTest.keep(name: String) {
        val px = onNodeWithTag("root").captureToImage().toPixelMap()
        val dir = System.getenv("MASON_SHOT_DIR") ?: return
        val img = BufferedImage(px.width, px.height, BufferedImage.TYPE_INT_ARGB)
        for (y in 0 until px.height) for (x in 0 until px.width) {
            val c = px[x, y]
            img.setRGB(x, y, ((c.alpha * 255).toInt() shl 24) or ((c.red * 255).toInt() shl 16) or ((c.green * 255).toInt() shl 8) or (c.blue * 255).toInt())
        }
        ImageIO.write(img, "png", File(dir, "$name.png"))
    }

    private fun ComposeUiTest.fits(tag: String, width: Dp) {
        val b = onNodeWithTag(tag, useUnmergedTree = true).getBoundsInRoot()
        assertTrue(b.left >= 0.dp && b.right <= width, "$tag leaves a $width screen: $b")
    }

    @Test fun theSectionFitsAPhoneWidthAndADesktopInLightAndDark() {
        for (dark in listOf(false, true)) for (width in listOf(360.dp, 700.dp)) {
            val suffix = "${width.value.toInt()}-${if (dark) "dark" else "light"}"
            val scenes = listOf(
                "groups" to model(answer),
                "no-groups" to model("""{"project":"web","test_groups":null}"""),
                "draft-errors" to model(answer).also { m ->
                    m.editTestGroups { d -> d.update(0) { it.copy(upTo = "30") }.update(1) { it.copy(name = "Medium", warnOnly = true) } }
                    m.testGroupsError = "test group `medium` is not in `nightly`: nightly must cover every group, so every test runs at least once a night"
                },
                "landing" to model(answer.replace(""""testing","nightly"""", """"testing","landing","nightly"""")),
                "viewer" to model(answer, owner = false),
            )
            for ((name, m) in scenes) runDesktopComposeUiTest(width = 800, height = 2200) {
                show(dark, width) { TestGroupsBody(m, m.settings!!) }
                if (name != "no-groups") {
                    fits("settings:test-groups:0:landing", width)
                    fits("settings:test-groups:0:nightly", width)
                    fits("settings:test-groups:0:warns", width)
                }
                keep("compose-$name-$suffix")
            }
        }
    }

    @Test fun editsStayADraftUntilSaveAndWarningOnlyAsks() {
        val sent = mutableListOf<Command>()
        val m = model(answer, sent = sent)
        runComposeUiTest {
            show(false, 700.dp) { TestGroupsBody(m, m.settings!!) }
            onNodeWithTag("settings:test-groups:0:nightly").assertIsNotEnabled()
            onNodeWithTag("settings:test-groups:1:warns").performScrollTo().performClick()
            assertTrue(sent.isEmpty())
            onNodeWithTag("settings:test-groups:save").performScrollTo().assertIsEnabled().performClick()
            assertTrue(sent.isEmpty())
            onNodeWithTag("settings:test-groups:confirm").performClick()
        }
        assertEquals(listOf("""{"confirm":true,"set":{"test_groups.medium.on_red":"warn"}}"""), sent.mapNotNull { it.raw?.json })
    }

    @Test fun theLandingLineGoesWhenAGroupTicksLanding() {
        val sent = mutableListOf<Command>()
        val m = model(answer, sent = sent)
        runComposeUiTest {
            show(false, 700.dp) { TestGroupsBody(m, m.settings!!) }
            onNodeWithText(TestGroups.NO_LANDING).assertExists()
            onNodeWithTag("settings:test-groups:0:landing").performScrollTo().assertIsOff().performClick().assertIsOn()
            onNodeWithText(TestGroups.NO_LANDING).assertDoesNotExist()
            onNodeWithText(TestGroups.CHANGED_AT_LANDING).assertExists()
            onNodeWithTag("settings:test-groups:0:landing").performScrollTo().performClick().assertIsOff()
            onNodeWithText(TestGroups.NO_LANDING).assertExists()
            onNodeWithTag("settings:test-groups:save").assertDoesNotExist()
            onNodeWithTag("settings:test-groups:0:landing").performScrollTo().performClick()
            onNodeWithTag("settings:test-groups:save").performScrollTo().performClick()
        }
        assertEquals(listOf("""{"set":{"test_groups.fast.steps":["develop","testing","landing","nightly"]}}"""), sent.mapNotNull { it.raw?.json })
    }

    @Test fun aViewerCannotChangeAnything() = runComposeUiTest {
        val m = model(answer, owner = false)
        show(false, 700.dp) { TestGroupsBody(m, m.settings!!) }
        onNodeWithTag("settings:test-groups:0:develop").assertIsNotEnabled()
        onNodeWithTag("settings:test-groups:0:warns").assertIsNotEnabled()
        onNodeWithTag("settings:test-groups:add").assertDoesNotExist()
        onNodeWithTag("settings:test-groups:0:remove").assertDoesNotExist()
    }

    @Test fun aWarningDrawsInYellowWithWords() {
        val card = ProjectCard(
            project = "web", active = true,
            ci = CiStatus(state = "warn", sha = "0374173abcdef", url = "https://example.test/run", full_state = "warn", full_sha = "a1ad6d7abcdef"),
        )
        val warned = RedTest(suite = "cargo-workspace", name = "slow::takes_an_hour", outcome = "warned", rerun = "reproduced", base = "green")
        for (dark in listOf(false, true)) runComposeUiTest {
            val m = model(answer)
            show(dark, 360.dp) {
                CiCard(m, ProjectCardContent.of(card, true))
                BatchStepsSection(listOf(BatchStep(id = "suites", name = "suites", state = "done", entered_ms = 1, left_ms = 60_000, outcome = "warned")), 100_000)
                RedTestsSection(listOf(warned, warned.copy(name = "fast::adds", outcome = "parked", parked_tasks = listOf(12L))))
                SuiteRunsSection(listOf(BatchSuiteRun(suite = "cargo-workspace", round = "1", result = "warned")))
            }
            onNodeWithTag("project-card:ci:web:warn", useUnmergedTree = true).assertExists()
            keep("compose-warning-360-${if (dark) "dark" else "light"}")
        }
    }
}
