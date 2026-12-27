// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol
import XCTest

@testable import MonitorCore

/// Task 3293: the button beside each red problem line of a project card, by the problem's fix
/// state, and what each press sends. No window, no clock: the time is passed in.
@MainActor
final class ProjectProblemTests: XCTestCase {
    private final class Sent { var commands: [Mason_V1_Command] = [] }

    private func fixture() -> (MonitorModel, Sent) {
        let m = MonitorModel()
        m.connected = true
        m.isOwner = true
        let sent = Sent()
        m.sender = { c in MainActor.assumeIsolated { sent.commands.append(c) } }
        return (m, sent)
    }

    private func problem(_ key: String, state: String, id: UInt64 = 0, task: UInt64 = 0, started: UInt64 = 0, line: String = "") -> Mason_V1_ProjectProblem {
        .with {
            $0.kind = "red_base"; $0.key = key; $0.line = "Base is red"; $0.open = "mason://landing"
            $0.fixState = state; $0.diagnosisID = id; $0.fixTask = task; $0.startedMs = started; $0.fixLine = line
        }
    }

    private func card(_ problems: [Mason_V1_ProjectProblem], line: String = "Base is red") -> Mason_V1_ProjectCard {
        var c = Mason_V1_ProjectCard()
        c.project = "p"
        c.active = true
        c.health = .with { $0.level = "error"; $0.line = line; $0.open = "mason://landing"; $0.problems = problems }
        return c
    }

    private func projects(_ c: Mason_V1_ProjectCard) -> Mason_V1_View {
        var v = Mason_V1_View()
        v.body = .projects(.with { $0.cards = [c] })
        return v
    }

    func testEachFixStateMapsToItsControl() {
        let now = Date(timeIntervalSince1970: 1_000)
        let started = UInt64(1_000_000 - 3 * 60_000)
        let c = ProjectCardContent(card([
            problem("a", state: "none"),
            problem("b", state: "diagnosing", id: 7, started: started),
            problem("c", state: "ready", id: 8),
            problem("d", state: "fixing", task: 42),
            problem("e", state: "fixing", line: "retrying after the next push"),
        ]), canAct: true, now: now)
        XCTAssertEqual(c.problems.map(\.control), [
            .fix,
            .diagnosing(id: 7, elapsed: "3 min"),
            .makeFixes(id: 8),
            .fixing(task: 42, line: ""),
            .fixing(task: 0, line: "retrying after the next push"),
        ])
        XCTAssertEqual(c.problems.map(\.control.label), ["Fix", "Diagnosing… 3 min", "Make fixes", "Fixing: #42", "retrying after the next push"])
        XCTAssertEqual(c.problems.map(\.control.isButton), [true, false, true, false, false])
        XCTAssertNil(c.problems[0].controlAddress)
        XCTAssertEqual(c.problems[1].controlAddress, "mason://diagnosis/7")
        XCTAssertEqual(c.problems[3].controlAddress, "mason://task/42")
        XCTAssertEqual(Page.from(url: URL(string: "mason://diagnosis/7")!), .diagnosis("7"))
        XCTAssertFalse(c.showsHealthLine)
    }

    func testEmptyProblemsFallsBackToHealthLine() {
        let c = ProjectCardContent(card([]), canAct: true)
        XCTAssertTrue(c.problems.isEmpty)
        XCTAssertTrue(c.showsHealthLine)
        XCTAssertEqual(c.healthLine, "Base is red")
        // A warn-level card keeps its one line too.
        var w = card([problem("a", state: "none")])
        w.health.level = "warn"
        let wc = ProjectCardContent(w, canAct: true)
        XCTAssertTrue(wc.problems.isEmpty)
        XCTAssertTrue(wc.showsHealthLine)
    }

    func testFixPostsTheProblemKeyAndShowsDiagnosingAtOnce() throws {
        let (m, sent) = fixture()
        let row = ProjectProblemRow(problem("red_base:p:abc", state: "none"))
        XCTAssertEqual(m.problemControl(project: "p", row), .fix)
        m.fixProblem(project: "p", key: "red_base:p:abc")
        let c = try XCTUnwrap(sent.commands.first)
        XCTAssertEqual(c.raw.method, "POST")
        XCTAssertEqual(c.raw.path, "/projects/p/problems/red_base:p:abc/diagnose")
        guard case .diagnosing = m.problemControl(project: "p", row) else { return XCTFail("not diagnosing at once") }
        XCTAssertTrue(m.problemControl(project: "p", row).label.hasPrefix("Diagnosing…"))
        // A view that still says none keeps it; one that says diagnosing hands over.
        m.apply(projects(card([problem("red_base:p:abc", state: "none")])))
        guard case .diagnosing = m.problemControl(project: "p", row) else { return XCTFail("a stale view undid it") }
        m.apply(projects(card([problem("red_base:p:abc", state: "diagnosing", id: 3)])))
        XCTAssertTrue(m.problemsStarting.isEmpty)
        XCTAssertEqual(m.problemControl(project: "p", row), .fix, "the row itself decides again")
    }

    func testARefusedFixGoesBackToTheButton() throws {
        let (m, sent) = fixture()
        let row = ProjectProblemRow(problem("k", state: "none"))
        m.fixProblem(project: "p", key: "k")
        var r = Mason_V1_CommandResult()
        r.id = try XCTUnwrap(sent.commands.first?.id)
        r.ok = false
        r.error = "no agent is free"
        m.handle(result: r)
        XCTAssertEqual(m.problemControl(project: "p", row), .fix)
        XCTAssertEqual(m.problemNotice, "no agent is free")
    }

    private let cardJSON = """
    {"ask":"Fix the red base?","why":"A test broke.","evidence":["log line"],"links":["https://example.com/x"],
     "route_models":{"deep":"model-a, high","strong":"model-b, max"},
     "options":[
       {"label":"Make the change","recommended":true,"action":{"action":"fix","route_hint":"deep","route_why":"small change",
         "parts":[{"title":"Fix it","plan":"edit","files":["a.rs"],"tests":["t"]}]}},
       {"label":"Dismiss","recommended":false,"action":{"action":"dismiss","reason":"flaky"}}]}
    """

    func testFixOptionPostsTheChosenRoute() throws {
        let card = try XCTUnwrap(ProblemCardContent(json: cardJSON))
        XCTAssertEqual(card.options.count, 2)
        let fix = try XCTUnwrap(card.options[0].fix)
        XCTAssertNil(card.options[1].fix)
        XCTAssertEqual(fix.parts.map(\.title), ["Fix it"])
        let routes = card.routeChoices(for: fix)
        XCTAssertEqual(routes.map(\.route), ["tasks", "deep", "strong"])
        XCTAssertEqual(routes.map(\.title), ["File tasks", "Fix now: standard agents", "Fix now: strongest agent"])
        XCTAssertEqual(routes.map(\.note), ["waits in the pipeline queue", "model-a, high", "model-b, max"])
        XCTAssertEqual(routes.map(\.recommended), [false, true, false])
        XCTAssertEqual(fix.routeWhy, "small change")

        let (m, sent) = fixture()
        m.openProblemSheet(project: "p", key: "red_base:p:abc", diagnosis: 8)
        XCTAssertEqual(m.diagnosisSubscription, "8")
        m.answerProblem(project: "p", key: "red_base:p:abc", option: card.options[0].index + 1, route: "deep")
        let c = try XCTUnwrap(sent.commands.last)
        XCTAssertEqual(c.raw.method, "POST")
        XCTAssertEqual(c.raw.path, "/projects/p/problems/red_base:p:abc/answer")
        let body = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(c.raw.json.utf8)) as? [String: Any])
        XCTAssertEqual(body["option"] as? Int, 1)
        XCTAssertEqual(body["route"] as? String, "deep")
        XCTAssertEqual(m.problemSheet?.sending, true)
        // A refusal stays in the sheet; an answer closes it.
        var r = Mason_V1_CommandResult()
        r.id = c.id
        r.ok = false
        r.error = "pick a route"
        m.handle(result: r)
        XCTAssertEqual(m.problemSheet?.error, "pick a route")
        XCTAssertEqual(m.problemSheet?.sending, false)
        r.ok = true
        r.error = ""
        r.json = "{\"said\":\"fix by deep: #9\"}"
        m.handle(result: r)
        XCTAssertNil(m.problemSheet)
        XCTAssertEqual(m.problemNotice, "fix by deep: #9")
        XCTAssertNil(m.ownerSessionDialog, "an answer without a session opens none")
        r.json = "{\"said\":\"opened owner session #55\",\"session\":55}"
        m.handle(result: r)
        XCTAssertEqual(m.ownerSessionDialog, 55)
        // A plain option sends no route.
        m.answerProblem(project: "p", key: "k", option: 2, route: nil)
        let plain = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(try XCTUnwrap(sent.commands.last).raw.json.utf8)) as? [String: Any])
        XCTAssertNil(plain["route"])
    }
}

/// Task 3293: the diagnosis page's live transcript.
@MainActor
final class DiagnosisPageTests: XCTestCase {
    private func view(_ id: String, _ lines: [(UInt64, String)], state: String = "running") -> Mason_V1_View {
        var v = Mason_V1_View()
        v.body = .diagnosis(.with {
            $0.id = id
            $0.state = state
            $0.transcript = lines.map { l in .with { $0.id = l.0; $0.kind = "agent"; $0.role = "agent"; $0.text = l.1 } }
        })
        return v
    }

    func testTranscriptAppendsFromViewUpdates() {
        let m = MonitorModel()
        m.go(.diagnosis("7"))
        XCTAssertEqual(m.diagnosisSubscription, "7")
        m.apply(view("7", [(1, "looking"), (2, "reading")]))
        XCTAssertEqual(m.diagnosisTranscript.messages.map(\.text), ["looking", "reading"])
        XCTAssertTrue(m.diagnosisTranscript.working)
        // The next push carries only the newest lines, one of them changed: nothing earlier is lost.
        m.apply(view("7", [(2, "reading files"), (3, "done")], state: "ended"))
        XCTAssertEqual(m.diagnosisTranscript.messages.map(\.text), ["looking", "reading files", "done"])
        XCTAssertFalse(m.diagnosisTranscript.working)
        // Another diagnosis starts over.
        m.go(.diagnosis("8"))
        m.apply(view("8", [(1, "other")]))
        XCTAssertEqual(m.diagnosisTranscript.messages.map(\.text), ["other"])
        // Off the page, a pushed view is dropped.
        m.go(.home)
        m.apply(view("8", [(1, "late"), (2, "later")]))
        XCTAssertEqual(m.diagnosisTranscript.messages.map(\.text), ["other"])
    }

    func testTalkToItPostsTheChatAndOpensTheSession() throws {
        let m = MonitorModel()
        m.connected = true
        m.isOwner = true
        var sent: [Mason_V1_Command] = []
        m.sender = { c in MainActor.assumeIsolated { sent.append(c) } }
        m.talkToDiagnosis("7")
        let c = try XCTUnwrap(sent.first)
        XCTAssertEqual(c.raw.method, "POST")
        XCTAssertEqual(c.raw.path, "/diagnoses/7/chat")
        var r = Mason_V1_CommandResult()
        r.id = c.id
        r.ok = true
        r.json = "{\"session\":{\"id\":55,\"created\":false}}"
        m.handle(result: r)
        XCTAssertEqual(m.ownerSessionDialog, 55)
    }
}
