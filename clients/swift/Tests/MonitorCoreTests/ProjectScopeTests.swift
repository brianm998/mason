// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest

@testable import MonitorCore

/// s321: every project-scoped view is stamped with its project; the model drops one for another filter.
@MainActor
final class ProjectScopeTests: XCTestCase {
    func header(_ project: String, attention: UInt32) -> Mason_V1_View {
        var h = Mason_V1_HeaderView()
        h.project = project
        h.attention = attention
        h.projects = ["a", "b"]
        var v = Mason_V1_View()
        v.body = .header(h)
        return v
    }

    func testAViewStampedForAnotherProjectIsDropped() {
        let m = MonitorModel()
        m.project = "b"
        m.apply(header("a", attention: 3))
        XCTAssertNil(m.header)
        m.apply(header("b", attention: 1))
        XCTAssertEqual(m.header?.attention, 1)
        var home = Mason_V1_HomeView()
        home.project = "a"
        var v = Mason_V1_View()
        v.body = .home(home)
        m.apply(v)
        XCTAssertNil(m.home)
    }

    func testChangingTheSelectionClearsCountsUntilTheNewViewArrives() {
        let m = MonitorModel()
        var h = header("", attention: 4)
        if case .header(var x)? = h.body {
            x.counts = [StateCount()]
            x.candidates = [Mason_V1_IntakeCandidate()]
            x.pendingIssues = [Mason_V1_PendingIssue()]
            h.body = .header(x)
        }
        m.apply(h)
        XCTAssertEqual(m.intakeEntries().count, 2)
        var g = Mason_V1_View()
        g.body = .taskGraph(Mason_V1_TaskGraphView())
        m.apply(g)
        XCTAssertNotNil(m.taskGraph)
        let home = Mason_V1_HomeView()
        var hv = Mason_V1_View()
        hv.body = .home(home)
        m.apply(hv)
        m.project = "b"
        XCTAssertEqual(m.header?.attention, 0)
        XCTAssertTrue(m.header?.counts.isEmpty ?? false)
        XCTAssertEqual(m.header?.projects, ["a", "b"])
        XCTAssertEqual(m.intakeEntries().count, 0)
        XCTAssertNil(m.home)
        XCTAssertNil(m.taskGraph)
        m.apply(g) // stamped for the old filter
        XCTAssertNil(m.taskGraph)
        var new = Mason_V1_TaskGraphView()
        new.project = "b"
        var nv = Mason_V1_View()
        nv.body = .taskGraph(new)
        m.apply(nv)
        XCTAssertEqual(m.taskGraph, new)
        m.apply(header("", attention: 4))
        XCTAssertEqual(m.header?.attention, 0)
        m.apply(header("b", attention: 1))
        XCTAssertEqual(m.header?.attention, 1)
    }

    func testAChangedProjectAsksForItsViewsOnce() {
        let m = MonitorModel()
        var side = Mason_V1_View()
        side.body = .sidebar(Mason_V1_SidebarView())
        m.apply(side)
        XCTAssertNotNil(m.sidebar)
        var asked: [(project: String, cleared: Bool)] = []
        m.subscribe = { asked.append((m.project, m.sidebar == nil)) }
        m.project = "b"
        XCTAssertEqual(asked.map(\.project), ["b"])
        XCTAssertEqual(asked.map(\.cleared), [true])
        m.project = "b"
        XCTAssertEqual(asked.count, 1)
        XCTAssertTrue(m.openReleaseSetup(.setupConfigured, project: "a"))
        XCTAssertEqual(asked.map(\.project), ["b", "a"])
    }

    func testAStaleLandingViewIsNeverKept() {
        let m = MonitorModel()
        var l = Mason_V1_LandingView()
        l.project = ""
        var v = Mason_V1_View()
        v.body = .landing(l)
        m.apply(v)
        XCTAssertNotNil(m.landing)
        m.project = "b"
        XCTAssertNil(m.landing)
        m.apply(v)
        XCTAssertNil(m.landing)
    }

    func testAMissingViewIsHiddenThenLoadingThenSlowUntilTheNewOneArrives() {
        var time = Date(timeIntervalSince1970: 1_000)
        let m = MonitorModel(now: { time })
        m.connected = true
        m.go(.landing)
        var l = Mason_V1_LandingView()
        var old = Mason_V1_View()
        old.body = .landing(l)
        m.apply(old)
        XCTAssertNil(m.loadState(.landing))
        time += 60
        m.project = "b"
        XCTAssertEqual(m.loadState(.landing), .hidden)
        time += 0.9
        XCTAssertEqual(m.loadState(.landing), .hidden)
        time += 0.1
        XCTAssertEqual(m.loadState(.landing), .loading)
        XCTAssertEqual(m.loadingText(.landing), "Loading Landing for b…")
        XCTAssertNil(m.slowText(.landing))
        time += 9
        XCTAssertEqual(m.loadState(.landing), .slow)
        XCTAssertEqual(m.slowText(.landing), "10 s, masond is slow to answer")
        m.connected = false
        XCTAssertEqual(m.loadState(.landing), .loading)
        m.connected = true
        // A late view of the old project does not end it.
        m.apply(old)
        XCTAssertEqual(m.loadState(.landing), .slow)
        l.project = "b"
        var new = Mason_V1_View()
        new.body = .landing(l)
        m.apply(new)
        XCTAssertNil(m.loadState(.landing))
        XCTAssertEqual(m.loadState(.sidebar), .slow)
        // A new connection asks again for what is still missing.
        var w = Mason_V1_ServerMessage()
        w.welcome = Mason_V1_Welcome()
        m.apply(w)
        XCTAssertEqual(m.loadState(.sidebar), .hidden)
    }
}
