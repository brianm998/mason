// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest

@testable import MonitorCore

/// The GitHub link model: pure, nothing rendered.
final class GithubLinksTests: XCTestCase {
    private func link(_ label: String, _ url: String, _ kind: String) -> Mason_V1_CiLink {
        var l = Mason_V1_CiLink(); l.label = label; l.url = url; l.kind = kind
        return l
    }

    private func suite(place: String, url: String = "", label: String = "") -> Mason_V1_BatchSuiteProgress {
        var s = Mason_V1_BatchSuiteProgress()
        s.name = "cargo-workspace"; s.place = place; s.url = url; s.urlLabel = label
        return s
    }

    func testGithubSuiteGetsALinkAndANodeSuiteDoesNot() {
        let g = GithubLinks.suite(suite(place: "GitHub", url: "https://github.com/o/r/actions/runs/1/job/2", label: "waiting for a runner unit (3/4)"))
        XCTAssertEqual(g?.title, "waiting for a runner unit (3/4)")
        XCTAssertEqual(GithubLinks.suite(suite(place: "GitHub", url: "https://github.com/o/r/actions/runs/1"))?.title, "GitHub")
        XCTAssertNil(GithubLinks.suite(suite(place: "marmot")))
        XCTAssertNil(GithubLinks.suite(suite(place: "GitHub", url: "file:///etc/passwd")))
    }

    func testCiLabelsFollowTheUrlKind() {
        var c = Mason_V1_BatchCi()
        c.url = "https://github.com/o/r/actions/runs/9"
        XCTAssertEqual(GithubLinks.ci(c)?.title, "CI run")
        for (kind, title) in [("run", "CI run"), ("job", "CI job"), ("actions", "CI queued (Actions)"), ("runners", "Runners")] {
            c.urlKind = kind
            XCTAssertEqual(GithubLinks.ci(c)?.title, title)
        }
        c.url = ""
        XCTAssertNil(GithubLinks.ci(c))
    }

    func testPullRequestBatchAndSeveralLinks() {
        var b = Mason_V1_BatchLine()
        b.prURL = "https://github.com/o/r/pull/5"
        XCTAssertEqual(GithubLinks.pullRequest(b)?.title, "PR")
        XCTAssertEqual(GithubLinks.batch(b).map(\.title), ["PR"])
        b.githubLinks = [link("suite lint", "https://github.com/o/r/actions/runs/1", "run"),
                         link("CI", "https://github.com/o/r/actions/runs/2", "run"),
                         link("PR", "https://github.com/o/r/pull/5", "pull_request")]
        let h = GithubLinks.header(b)
        XCTAssertEqual(h?.first.title, "suite lint")
        XCTAssertEqual(h?.rest.map(\.title), ["CI", "PR"])
        XCTAssertEqual(GithubLinks.batch(b).count, 3)
    }

    func testNonGithubBatchHasNoLinks() {
        var b = Mason_V1_BatchLine()
        b.suites = [suite(place: "this Mac")]
        XCTAssertTrue(GithubLinks.batch(b).isEmpty)
        XCTAssertNil(GithubLinks.header(b))
    }

    func testTaskRowChips() {
        var r = Mason_V1_TaskRow()
        XCTAssertTrue(GithubLinks.chips(r).isEmpty)
        XCTAssertTrue(TaskCardContent(row: r).github.isEmpty)
        r.activeGithub = [link("x", "https://github.com/o/r/actions/runs/1", "run"),
                          link("y", "https://github.com/o/r/actions/runners", "runners"),
                          link("z", "https://github.com/o/r/actions", "actions")]
        XCTAssertEqual(GithubLinks.chips(r).map(\.title), ["run", "runners", "queued"])
        XCTAssertEqual(TaskCardContent(row: r).github.count, 3)
    }

    func testAgentWaitingOnGithubShowsItsRun() {
        var a = Mason_V1_ActiveModel()
        a.place = "github"; a.runURL = "https://github.com/o/r/actions/runs/7"
        XCTAssertNotNil(GithubLinks.session(a))
        a.place = "here"
        XCTAssertNil(GithubLinks.session(a))
    }
}
