// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.ActiveModel
import mason.v1.BatchCi
import mason.v1.BatchLine
import mason.v1.BatchSuiteProgress
import mason.v1.CiLink
import mason.v1.TaskRow
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

class GithubLinksTest {
    private fun suite(place: String, url: String = "", label: String = "") =
        BatchSuiteProgress(name = "cargo-workspace", place = place, url = url, url_label = label)

    @Test fun githubSuiteGetsALinkAndANodeSuiteDoesNot() {
        val g = GithubLinks.suite(suite("GitHub", "https://github.com/o/r/actions/runs/1/job/2", "waiting for a runner unit (3/4)"))
        assertEquals("waiting for a runner unit (3/4)", g?.title)
        assertEquals("GitHub", GithubLinks.suite(suite("GitHub", "https://github.com/o/r/actions/runs/1"))?.title)
        assertNull(GithubLinks.suite(suite("marmot")))
        assertNull(GithubLinks.suite(suite("GitHub", "file:///etc/passwd")))
    }

    @Test fun ciLabelsFollowTheUrlKind() {
        val url = "https://github.com/o/r/actions/runs/9"
        assertEquals("CI run", GithubLinks.ci(BatchCi(url = url))?.title)
        for ((kind, title) in listOf("run" to "CI run", "job" to "CI job", "actions" to "CI queued (Actions)", "runners" to "Runners")) {
            assertEquals(title, GithubLinks.ci(BatchCi(url = url, url_kind = kind))?.title)
        }
        assertNull(GithubLinks.ci(BatchCi(url = "")))
    }

    @Test fun pullRequestBatchAndSeveralLinks() {
        val pr = BatchLine(pr_url = "https://github.com/o/r/pull/5")
        assertEquals("PR", GithubLinks.pullRequest(pr)?.title)
        assertEquals(listOf("PR"), GithubLinks.batch(pr).map { it.title })
        val b = pr.copy(github_links = listOf(
            CiLink("suite lint", "https://github.com/o/r/actions/runs/1", "run"),
            CiLink("CI", "https://github.com/o/r/actions/runs/2", "run"),
            CiLink("PR", "https://github.com/o/r/pull/5", "pull_request"),
        ))
        val h = GithubLinks.header(b)
        assertEquals("suite lint", h?.first?.title)
        assertEquals(listOf("CI", "PR"), h?.second?.map { it.title })
        assertEquals(3, GithubLinks.batch(b).size)
    }

    @Test fun nonGithubBatchHasNoLinks() {
        val b = BatchLine(suites = listOf(suite("this Mac")))
        assertTrue(GithubLinks.batch(b).isEmpty())
        assertNull(GithubLinks.header(b))
    }

    @Test fun olderFieldsStillGiveSuiteAndCiLinks() {
        val b = BatchLine(
            suites = listOf(suite("GitHub", "https://github.com/o/r/actions/runs/1")),
            ci = BatchCi(url = "https://github.com/o/r/actions/runs/2", url_kind = "actions"),
        )
        assertEquals(listOf("GitHub", "CI queued (Actions)"), GithubLinks.batch(b).map { it.title })
    }

    @Test fun taskRowChips() {
        val r = TaskRow()
        assertTrue(GithubLinks.chips(r).isEmpty())
        assertTrue(TaskCardContent.of(r).github.isEmpty())
        val g = r.copy(active_github = listOf(
            CiLink("x", "https://github.com/o/r/actions/runs/1", "run"),
            CiLink("y", "https://github.com/o/r/actions/runners", "runners"),
            CiLink("z", "https://github.com/o/r/actions", "actions"),
        ))
        assertEquals(listOf("run", "runners", "queued"), GithubLinks.chips(g).map { it.title })
        assertEquals(3, TaskCardContent.of(g).github.size)
    }

    @Test fun agentWaitingOnGithubShowsItsRun() {
        val a = ActiveModel(place = "github", run_url = "https://github.com/o/r/actions/runs/7")
        assertNotNull(GithubLinks.session(a))
        assertEquals("GitHub run (ubuntu)", GithubLinks.session(a.copy(runs_on = "ubuntu"))?.title)
        assertNull(GithubLinks.session(a.copy(place = "here")))
    }
}
