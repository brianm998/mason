// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.platform.UriHandler
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.runComposeUiTest
import mason.monitor.*
import mason.v1.BatchLine
import mason.v1.BatchMember
import mason.v1.BatchSuiteProgress
import mason.v1.CiLink
import mason.v1.TaskLanding
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

/** Task #2665: the GitHub links of a batch and the chip on a task card, rendered offscreen. */
@OptIn(ExperimentalTestApi::class)
class GithubLinksUiTest {
    private val theme = Theme(dark = false, scale = 1.0)

    private class Recorder : UriHandler {
        val opened = mutableListOf<String>()
        override fun openUri(uri: String) { opened += uri }
    }

    private val jobUrl = "https://github.com/o/r/actions/runs/1/job/2"

    private fun batch() = BatchLine(
        id = 3, running = true, phase = "running suites", phase_words = "running suites",
        suites = listOf(BatchSuiteProgress(name = "cargo-workspace", place = "GitHub", url = jobUrl, url_label = "job")),
        members = listOf(BatchMember(task = 1, standing = "verifying")),
        github_links = listOf(
            CiLink("suite cargo-workspace", jobUrl, "job"),
            CiLink("PR", "https://github.com/o/r/pull/5", "pull_request"),
        ),
    )

    @Test fun aBatchWithAGithubSuiteHasAClickableHeaderLink() = runComposeUiTest {
        val model = MonitorModel(MemoryPreferences())
        val rec = Recorder()
        val items = listOf(TaskLanding(task = 1, key = "#1", title = "t", project = "web", status = "in_batch", batch = 3, standing = "verifying"))
        setContent {
            CompositionLocalProvider(LocalTheme provides theme, LocalUriHandler provides rec) { LandingItems(model, items, listOf(batch())) }
        }
        onNodeWithTag("github:header:3", useUnmergedTree = true).performClick()
        assertEquals(listOf(jobUrl), rec.opened)
        onNodeWithTag("github:header:3:more", useUnmergedTree = true).assertExists()
    }

    @Test fun aBatchWithoutLinksHasNoHeaderLink() = runComposeUiTest {
        val model = MonitorModel(MemoryPreferences())
        val items = listOf(TaskLanding(task = 1, key = "#1", title = "t", project = "web", status = "in_batch", batch = 3))
        setContent {
            CompositionLocalProvider(LocalTheme provides theme) {
                LandingItems(model, items, listOf(BatchLine(id = 3, suites = listOf(BatchSuiteProgress(name = "x", place = "marmot")))))
            }
        }
        onNodeWithTag("github:header:3", useUnmergedTree = true).assertDoesNotExist()
    }

    @Test fun theCardChipOpensGithubAndNotTheTask() = runComposeUiTest {
        val rec = Recorder()
        var opened = 0L
        val content = TaskCardContent(id = 7, key = "#7", project = "web", title = "t",
            github = listOf(GithubLink("run", "https://github.com/o/r/actions/runs/1", "run")))
        setContent {
            CompositionLocalProvider(LocalTheme provides theme, LocalUriHandler provides rec) {
                TaskCard(content, TaskCardSize.S, open = { opened = it })
            }
        }
        onNodeWithTag("card:7:github:run", useUnmergedTree = true).performClick()
        assertEquals(listOf("https://github.com/o/r/actions/runs/1"), rec.opened)
        assertEquals(0L, opened, "the chip does not open the task")
        onNodeWithTag("graph:card:7").performClick()
        assertEquals(7L, opened, "the rest of the card still does")
        assertTrue(rec.opened.size == 1)
    }

    @Test fun aCardWithoutChipsHasNone() = runComposeUiTest {
        setContent { CompositionLocalProvider(LocalTheme provides theme) { TaskCard(TaskCardContent(id = 7, key = "#7", title = "t"), TaskCardSize.S) } }
        onNodeWithTag("card:7:github:run", useUnmergedTree = true).assertDoesNotExist()
    }
}
