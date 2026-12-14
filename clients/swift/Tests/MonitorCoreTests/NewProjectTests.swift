// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest
import MasonProtocol
@testable import MonitorCore

/// The New Project wizard's state (#2118), driven with the daemon's answers as fixtures.
@MainActor
final class NewProjectTests: XCTestCase {
    static let show = """
    {"session":{"id":7,"kind":"newproject"},"ready":true,"blocked":null,
     "brief":{"name":"Trail","summary":"A hiking log","platforms":["iOS","Android"],"host":"local","private":true,"_assessment":{}},
     "assessment":{"placement":"favor-local","blocking":false,"machines":[
       {"machine":"coordinator","verdict":"can_build_and_test","why":"Xcode 17 is here"},
       {"machine":"marmot","verdict":"can_build","why":"no simulator","missing":[{"what":"iOS runtime","how":"install it in Xcode"}]}]}}
    """

    static func steps(checkStatus: String? = nil, state: String = "pending", passed: Bool = false, version: Int = 1) -> String {
        var step = "{\"n\":1,\"step\":{\"host\":\"coordinator\",\"run\":\"touch ~/.config/mason/tokens/gh\",\"why\":\"token\",\"url\":\"https://github.com/settings/tokens\",\"check\":\"file:~/.config/mason/tokens/gh\"},\"state\":\"\(state)\",\"note\":\"\",\"passed\":\(passed)"
        if let c = checkStatus { step += ",\"check\":{\"status\":\"\(c)\",\"text\":\"no such file\"}" }
        step += "}"
        return "{\"version\":\(version),\"why\":\"before Create\",\"steps\":[\(step)],\"blocking\":[]}"
    }

    static let tasks = """
    {"version":2,"project":null,"proof_task":null,"tasks":[
      {"key":"a","title":"Skeleton","body":"b1","after":[],"priority":"normal"},
      {"key":"b","title":"Login","body":"b2","after":["a"],"priority":"normal"},
      {"key":"c","title":"Profile","body":"b3","after":["b"],"priority":"low","filed":41}]}
    """

    func testShowDecodesBriefAssessmentAndReadiness() {
        var s = NewProjectState()
        s.apply(show: Self.show)
        XCTAssertEqual(s.session, 7)
        XCTAssertTrue(s.ready)
        XCTAssertEqual(s.brief.fields.map(\.key), ["name", "summary", "platforms", "host", "private"])
        XCTAssertEqual(s.brief.fields[2].value, "iOS, Android")
        XCTAssertEqual(s.brief.fields[4].value, "yes")
        let m = s.assessment!.machines
        XCTAssertEqual(m.map(\.verdict), [.buildsAndTests, .buildsOnly])
        XCTAssertEqual(m[1].missing, [MissingItem(what: "iOS runtime", how: "install it in Xcode")])
        XCTAssertFalse(s.blocked)
    }

    func testStepsDecodeWithTheCheckResult() {
        let s = NewProjectSteps(json: Self.steps(checkStatus: "failed", state: "done"))!
        XCTAssertEqual(s.steps[0].url, "https://github.com/settings/tokens")
        XCTAssertEqual(s.steps[0].checkWords, "failed: no such file")
        XCTAssertEqual(s.failed, 1)
        XCTAssertEqual(s.blocking.count, 1)
        XCTAssertEqual(NewProjectSteps(json: Self.steps(checkStatus: "unknown", state: "done", passed: true))!.steps[0].checkWords, "can't verify: no such file")
        XCTAssertNil(NewProjectSteps(json: Self.steps())!.steps[0].checkWords)
    }

    func testTasksDecodeWithDependencyDepth() {
        let t = NewProjectTasks(json: Self.tasks)!
        XCTAssertEqual(t.tasks.map { t.depth(of: $0) }, [0, 1, 2])
        XCTAssertEqual(t.tasks[2].filed, 41)
        XCTAssertFalse(t.allFiled)
    }

    func testCreatedDecodes() {
        let c = NewProjectCreated(json: "{\"project\":\"trail\",\"dir\":\"/r/trail\",\"url\":\"https://github.com/o/trail\",\"warnings\":[\"w\"],\"proof_task\":9}")!
        XCTAssertEqual(c.project, "trail")
        XCTAssertEqual(c.url, "https://github.com/o/trail")
        XCTAssertEqual(c.proofTask, 9)
        XCTAssertNil(NewProjectCreated(json: "{}"))
    }

    private func notice(_ what: String, _ meta: String, text: String = "") -> ChatMessage {
        var m = Mason_V1_OwnerMessage()
        m.id = 1; m.role = "tool"; m.kind = "notice"; m.text = text
        m.meta = "{\"what\":\"\(what)\",\(meta)}"
        return ChatMessage(proto: m)
    }

    func testSessionUpdatesDecode() {
        var s = NewProjectState()
        s.apply(notices: [notice("brief", "\"brief\":{\"name\":\"Trail\"},\"ready\":false")])
        XCTAssertEqual(s.brief.fields.first?.value, "Trail")
        XCTAssertFalse(s.ready)
        s.apply(notices: [notice("ready", "\"summary\":\"x\"")])
        XCTAssertTrue(s.ready)
        s.apply(notices: [notice("assessment", "\"assessment\":{\"blocking\":true,\"placement\":\"local\",\"machines\":[{\"machine\":\"coordinator\",\"verdict\":\"cannot\",\"why\":\"no Xcode\"}]},\"reason\":\"no machine can test it\"")])
        XCTAssertTrue(s.blocked)
        XCTAssertEqual(s.blockedReason, "no machine can test it")
        XCTAssertEqual(s.assessment?.machines.first?.verdict, .cannot)
        XCTAssertEqual(s.apply(notices: [notice("steps", "\"version\":2,\"count\":1")]), .steps)
        XCTAssertEqual(s.apply(notices: [notice("step_check_failed", "\"step\":1")]), .steps)
        XCTAssertEqual(s.apply(notices: [notice("tasks", "\"version\":1,\"count\":3")]), .tasks)
        s.creating = true
        s.apply(notices: [notice("creating_repo", "\"host\":\"github\"", text: "Creating the repository")])
        XCTAssertEqual(s.progress, ["Creating the repository"])
        s.apply(notices: [notice("create_failed", "\"error\":\"boom\"")])
        XCTAssertFalse(s.creating)
        XCTAssertEqual(s.error, "boom")
    }

    func testRevisedStepsAreMarked() {
        var s = NewProjectState()
        s.apply(steps: NewProjectSteps(json: Self.steps(version: 1))!)
        XCTAssertFalse(s.stepsRevised)
        s.apply(steps: NewProjectSteps(json: Self.steps(version: 2))!)
        XCTAssertTrue(s.stepsRevised)
    }

    /// Create enablement: not ready, blocking, failed check, all passed.
    func testCreateEnablementTable() {
        func step(_ check: String, passed: Bool) -> NewProjectStep {
            var s = NewProjectStep(n: 1); s.check = check; s.passed = passed; return s
        }
        let table: [(String, Bool, Bool, [NewProjectStep], Bool)] = [
            ("not ready", false, false, [], false),
            ("blocking assessment", true, true, [], false),
            ("failed check", true, false, [step("file:x", passed: false)], false),
            ("all passed", true, false, [step("file:x", passed: true)], true),
            ("no steps", true, false, [], true),
            ("a step with no check never holds it up", true, false, [step("", passed: false)], true),
        ]
        for (name, ready, blocked, steps, want) in table {
            XCTAssertEqual(NewProjectRules.canCreate(ready: ready, blocked: blocked, steps: steps), want, name)
            XCTAssertEqual(NewProjectRules.whyNotCreate(ready: ready, blocked: blocked, steps: steps) == nil, want, name)
        }
        XCTAssertEqual(NewProjectRules.whyNotCreate(ready: false, blocked: false, steps: []), "Waiting for you to confirm the brief in the chat.")
        XCTAssertTrue(NewProjectRules.createReasonNeedsOwner(ready: false, blocked: false, steps: []))
        XCTAssertTrue(NewProjectRules.createReasonNeedsOwner(ready: true, blocked: false, steps: [step("file:x", passed: false)]))
        XCTAssertFalse(NewProjectRules.createReasonNeedsOwner(ready: false, blocked: true, steps: []))
        XCTAssertFalse(NewProjectRules.createReasonNeedsOwner(ready: true, blocked: false, steps: []))
        XCTAssertFalse(NewProjectRules.canCreate(ready: true, blocked: false, steps: [], creating: true))
        XCTAssertFalse(NewProjectRules.canCreate(ready: true, blocked: false, steps: [], created: true))
    }

    func testApproveBodyHasTheSelectedKeysInOrder() {
        var s = NewProjectState()
        s.apply(tasks: NewProjectTasks(json: Self.tasks)!)
        XCTAssertEqual(s.approveBody, "{}")
        s.toggleSelected("b"); s.toggleSelected("a")
        XCTAssertEqual(s.approveBody, "{\"keys\":[\"a\",\"b\"]}")
    }

    // MARK: through the model

    @MainActor final class Fake {
        var sent: [Mason_V1_Command] = []
        let model = MonitorModel()
        init() {
            model.sender = { [unowned self] c in self.sent.append(c) }
            var w = Mason_V1_ServerMessage()
            w.welcome = .with { $0.protocol = 2; $0.owner = true }
            model.apply(w)
        }
        func reply(_ id: String, _ json: String, ok: Bool = true, error: String = "") {
            var r = Mason_V1_CommandResult()
            r.id = id; r.ok = ok; r.json = json; r.error = error
            var sm = Mason_V1_ServerMessage()
            sm.result = r
            model.apply(sm)
        }
        var paths: [String] { sent.map { $0.raw.path } }
    }

    func testStartOpensTheSessionAndFetchesEverything() {
        let f = Fake()
        f.model.startNewProject(prompt: "a hiking log")
        XCTAssertEqual(f.sent.last?.raw.path, "/newproject")
        XCTAssertTrue(f.sent.last!.raw.json.contains("hiking"))
        f.reply("np-open", "{\"session\":{\"id\":7}}")
        XCTAssertEqual(f.model.newProject?.session, 7)
        XCTAssertEqual(f.model.ownerSessionDialog, 7)
        XCTAssertTrue(f.paths.contains("/newproject/7"))
        XCTAssertTrue(f.paths.contains("/newproject/7/steps"))
        XCTAssertTrue(f.paths.contains("/newproject/7/tasks"))
        f.reply("np-show", Self.show)
        f.reply("np-steps", Self.steps(checkStatus: "ok", state: "done", passed: true))
        XCTAssertTrue(f.model.newProject!.canCreate)
        f.model.createNewProject()
        XCTAssertEqual(f.sent.last?.raw.path, "/newproject/7/create")
        f.reply("np-create", "{\"project\":\"trail\",\"dir\":\"/r/trail\"}")
        XCTAssertEqual(f.model.newProject?.created?.project, "trail")
        f.model.openNewProject()
        XCTAssertEqual(f.model.project, "trail")
    }

    func testAViewerCannotStart() {
        let m = MonitorModel()
        var w = Mason_V1_ServerMessage()
        w.welcome = .with { $0.protocol = 2; $0.owner = false }
        m.apply(w)
        m.startNewProject()
        XCTAssertNil(m.newProject)
    }

    func testAMarkedStepIsSentAndAFailedCreateShowsTheDaemonsWords() {
        let f = Fake()
        f.model.resumeNewProject(7)
        f.model.markNewProjectStep(1, state: "done")
        XCTAssertEqual(f.sent.last?.raw.path, "/newproject/7/steps/1")
        f.reply("np-step:1", Self.steps(checkStatus: "failed", state: "done"))
        XCTAssertEqual(f.model.newProject?.steps.failed, 1)
        f.reply("np-show", Self.show)
        f.model.newProject?.creating = false
        f.reply("np-create", "{\"error\":\"setup steps not done\"}", ok: false, error: "409")
        XCTAssertEqual(f.model.newProject?.error, "setup steps not done")
    }

    /// The Setup label counts the open steps; none open says all are done.
    func testSetupLabelCountsOpenSteps() {
        func steps(_ passed: [Bool]) -> NewProjectSteps {
            var out = NewProjectSteps()
            out.steps = passed.enumerated().map { i, p in var s = NewProjectStep(n: i + 1); s.passed = p; return s }
            return out
        }
        XCTAssertEqual(steps([false, false]).label, "2 steps for you")
        XCTAssertEqual(steps([true, false]).label, "1 step for you")
        XCTAssertEqual(steps([true, true]).label, "All 2 steps done")
        XCTAssertEqual(steps([true]).label, "Step done")
        XCTAssertFalse(steps([true, true]).label.contains("for you"))
        XCTAssertEqual(steps([false]).label, "1 step for you")
    }
}
