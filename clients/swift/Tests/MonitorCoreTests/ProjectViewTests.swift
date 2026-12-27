// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol
import XCTest

@testable import MonitorCore

/// Decision 2889: the Project view's card content, colour and address.
@MainActor
final class ProjectViewTests: XCTestCase {
    final class Sent: @unchecked Sendable { var commands: [Mason_V1_Command] = [] }

    private func card(active: Bool = true, level: String = "ok", configured: Bool = true, zero: Bool = false) -> Mason_V1_ProjectCard {
        var c = Mason_V1_ProjectCard()
        c.project = "mason"
        c.active = active
        c.health = .with { $0.level = level; if level != "ok" { $0.line = "2 tasks failed"; $0.open = "mason://section/failed" } }
        var a = Mason_V1_StateCount(); a.state = "developing"; a.count = 3; a.label = "Developing"
        var b = Mason_V1_StateCount(); b.state = "failed"; b.count = zero ? 0 : 2; b.label = "Failed"
        c.counts = [a, b]
        c.release = .with { $0.configured = configured; $0.known = true }
        return c
    }

    func testToneForInactiveOkWarnAndError() {
        XCTAssertEqual(ProjectCardTone.of(card(active: false)), .inactive)
        XCTAssertEqual(ProjectCardTone.of(card(active: false, level: "warn")), .warn)
        XCTAssertEqual(ProjectCardTone.of(card(active: false, level: "error")), .error)
        // The band follows `active`, which the content carries apart from the tone.
        XCTAssertFalse(ProjectCardContent(card(active: false, level: "error"), canAct: true).active)
        XCTAssertTrue(ProjectCardContent(card(), canAct: true).active)
        XCTAssertEqual(ProjectCardTone.of(card()), .ok)
        XCTAssertEqual(ProjectCardTone.of(card(level: "warn")), .warn)
        XCTAssertEqual(ProjectCardTone.of(card(level: "error")), .error)
    }

    func testSelfLabelHiddenWhenNamedMason() {
        func label(_ name: String, isSelf: Bool) -> String? {
            var c = card()
            c.project = name
            c.isSelf = isSelf
            return ProjectCardContent(c, canAct: true).selfLabel
        }
        XCTAssertNil(label("mason", isSelf: true))
        XCTAssertNil(label("MASON", isSelf: true))
        XCTAssertEqual(label("pipeline", isSelf: true), "MASON")
        XCTAssertNil(label("pipeline", isSelf: false))
    }

    func testZeroCountsAreHidden() {
        let c = ProjectCardContent(card(zero: true), canAct: true)
        XCTAssertEqual(c.tiles.map(\.state), ["developing"])
    }

    func testHealthLineOnlyForWarnAndError() {
        XCTAssertEqual(ProjectCardContent(card(), canAct: true).healthLine, "")
        let e = ProjectCardContent(card(level: "error"), canAct: true)
        XCTAssertEqual(e.healthLine, "2 tasks failed")
        XCTAssertEqual(e.healthOpen, "mason://section/failed")
        // Inactive still shows the line.
        XCTAssertEqual(ProjectCardContent(card(active: false, level: "warn"), canAct: true).healthLine, "2 tasks failed")
    }

    func testSetUpReleasesWhenNotConfigured() {
        XCTAssertTrue(ProjectCardContent(card(configured: false), canAct: true).setUpReleases)
        XCTAssertFalse(ProjectCardContent(card(configured: true), canAct: true).setUpReleases)
    }

    func testUnknownReleaseStateOffersNoSetup() {
        var c = card(configured: false)
        c.release = .with { $0.known = false }
        let v = ProjectCardContent(c, canAct: true)
        XCTAssertTrue(v.releasesLoading)
        XCTAssertFalse(v.setUpReleases)
        c.clearRelease()
        XCTAssertFalse(ProjectCardContent(c, canAct: true).setUpReleases)
    }

    func testControlsAreHiddenOnAViewerDevice() {
        let v = ProjectCardContent(card(), canAct: false)
        XCTAssertFalse(v.showExpress)
        XCTAssertFalse(v.showPause)
        XCTAssertTrue(ProjectCardContent(card(), canAct: true).showExpress)
    }

    func testExpressShowsAnActivePause() {
        var c = card()
        c.testingPause = .with { $0.active = true; $0.landed = 31; $0.setSize = 84 }
        XCTAssertEqual(ProjectCardContent(c, canAct: true).expressLabel, "Resume testing")
    }

    func testPauseAndResumeSendTheExistingCommands() {
        let m = MonitorModel()
        m.connected = true
        m.isOwner = true
        let log = Sent()
        m.sender = { c in log.commands.append(c) }
        m.togglePause(project: "mason", paused: false)
        XCTAssertEqual(log.commands.last?.pause.project, "mason")
        XCTAssertEqual(log.commands.last?.pause.mode, "all")
        m.togglePause(project: "mason", paused: true)
        XCTAssertEqual(log.commands.last?.resume.project, "mason")
    }

    func testTitleFiltersAndGoesHomeAndTileOpensTheSection() {
        let m = MonitorModel()
        m.go(.landing)
        m.showProject("mason")
        XCTAssertEqual(m.project, "mason")
        XCTAssertEqual(m.page, .home)
        m.openProjectState("mason", state: "failed")
        XCTAssertEqual(m.page, .section("failed"))
    }

    /// The card's double-click calls `showProject`: filter to the project and go Home.
    func testCardDoubleClickFiltersToTheProjectAndGoesHome() {
        let m = MonitorModel()
        m.go(.landing)
        m.showProject("mason")
        XCTAssertEqual(m.project, "mason")
        XCTAssertEqual(m.page, .home)
    }

    func testProjectsAddressRoundTrips() {
        XCTAssertEqual(Page.projects.url.absoluteString, "mason://projects")
        XCTAssertEqual(Page.from(url: URL(string: "mason://projects")!), .projects)
        var h = NavHistory()
        h.go(.projects)
        XCTAssertEqual(h.current, .projects)
        h.goBack()
        XCTAssertEqual(h.current, .home)
        h.goForward()
        XCTAssertEqual(h.current, .projects)
    }

    func testThePageSubscribesToTheProjectsView() {
        let m = MonitorModel()
        m.visible = true
        m.go(.projects)
        XCTAssertTrue(MonitorConnection.subscribe(for: m).views.contains(.projects))
    }

    func testTheButtonHasItsIdentifierAndHint() {
        XCTAssertEqual(ProjectCardContent.buttonIdentifier, "nav:projects")
        XCTAssertEqual(ProjectCardContent.buttonHint, "Project view: every project as a card, with its task counts, releases, health and controls")
    }

    // Task 3061: the CI card.

    private func ci(_ state: String, url: String = "https://github.com/o/r/actions/runs/7") -> Mason_V1_CiStatus {
        .with { $0.state = state; $0.url = url; $0.sha = "0374173abcdef"; $0.line = "CI \(state)" }
    }

    func testCiCardToneIsRedOnlyForRed() {
        for state in ["green", "running", "rerunning", "unknown", "none"] {
            XCTAssertFalse(CiCardTone.of(state: state).redBackground, state)
        }
        XCTAssertTrue(CiCardTone.of(state: "red").redBackground)
        XCTAssertEqual(CiCardTone.of(state: "green"), .green)
        XCTAssertEqual(CiCardTone.of(state: "rerunning"), .rerunning)
        XCTAssertEqual(CiCardTone.of(state: "something new"), .unknown)
    }

    func testAWarningCiIsItsOwnToneWithAWord() {
        XCTAssertEqual(CiCardTone.of(state: "warn"), .warn)
        XCTAssertFalse(CiCardTone.warn.redBackground)
        XCTAssertEqual(CiCardContent(ci("warn")).word, "Warning")
        var s = ci("warn")
        s.fullState = "warn"; s.fullSha = "a1ad6d7abcdef"
        XCTAssertEqual(CiCardContent(s).fullLine, "Full CI: warning a1ad6d7")
        s.fullLine = "Full run on a1ad6d7 was red"
        XCTAssertEqual(CiCardContent(s).fullLine, "Full run on a1ad6d7 was red (warning)")
    }

    func testCiCardLinkIsTheUrlAndAbsentWhenEmpty() {
        let c = CiCardContent(ci("red"))
        XCTAssertEqual(c.link?.absoluteString, "https://github.com/o/r/actions/runs/7")
        XCTAssertEqual(c.sha, "0374173")
        XCTAssertEqual(c.word, "Red")
        XCTAssertNil(CiCardContent(ci("green", url: "")).link)
        XCTAssertNil(CiCardContent(ci("none")).link)
        XCTAssertEqual(CiCardContent(ci("none")).word, "No CI configured")
    }

    func testCiCardCarriesTheFullRunLine() {
        let now = Date(timeIntervalSince1970: 1_000_000)
        var s = ci("red")
        s.fullState = "red"; s.fullSha = "a1ad6d7abcdef"; s.fullURL = "https://github.com/o/r/actions/runs/9"
        s.fullSinceMs = (1_000_000 - 7200) * 1000; s.fullBehind = 2; s.fullRunning = true
        let c = CiCardContent(s, now: now)
        XCTAssertEqual(c.fullLine, "Full CI: red a1ad6d7 2 h ago, 2 behind, another running")
        XCTAssertEqual(c.fullLink?.absoluteString, "https://github.com/o/r/actions/runs/9")
        XCTAssertTrue(c.fullTone.redBackground)
        XCTAssertEqual(CiCardContent(ci("green")).fullLine, "")
        // A settled run is worded by the daemon and is neither red nor green.
        s.fullState = "settled"; s.fullLine = "Full run on a1ad6d7 was red"
        let settled = CiCardContent(s)
        XCTAssertEqual(settled.fullLine, "Full run on a1ad6d7 was red")
        XCTAssertEqual(settled.fullTone, .unknown)
    }

    func testCiCardAgeAndCardWithoutCiField() {
        let now = Date(timeIntervalSince1970: 1_000_000)
        var s = ci("green")
        s.sinceMs = (1_000_000 - 300) * 1000
        XCTAssertEqual(CiCardContent(s, now: now).age, "5 min ago")
        // A card from a daemon that sends no `ci` reads as no CI, and the project card's tone is untouched.
        let c = ProjectCardContent(card(), canAct: true)
        XCTAssertEqual(c.ci.tone, .none)
        XCTAssertEqual(c.tone, .ok)
    }
}
