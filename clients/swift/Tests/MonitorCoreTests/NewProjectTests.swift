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

    // MARK: design mode

    static func designShow(spec: String, mode: String = "design", plan: String = "null") -> String {
        "{\"session\":{\"id\":7},\"ready\":true,\"mode\":\"\(mode)\",\"spec\":\(spec),\"plan\":\(plan),\"brief\":{\"name\":\"Trail\"}}"
    }

    static let planJSON = """
    {"session":9,"state":"filed","why":null,"tasks":[
      {"id":101,"title":"Skeleton","milestone":1,"state":"landed"},
      {"id":102,"title":"Login","milestone":1,"state":"developing"},
      {"id":103,"title":"Profile","milestone":2,"state":"queued"}]}
    """

    func testTheStartChoiceSendsTheMode() {
        let f = Fake()
        f.model.startNewProject(prompt: "  a hiking log ", mode: .design)
        XCTAssertTrue(f.sent.last!.raw.json.contains("\"mode\":\"design\""))
        XCTAssertTrue(f.sent.last!.raw.json.contains("a hiking log"))
        let g = Fake()
        g.model.startNewProject(mode: .skeleton)
        XCTAssertEqual(g.sent.last?.raw.json, "{\"mode\":\"skeleton\"}")
    }

    func testStartIsDisabledForAnEmptyDesignPrompt() {
        XCTAssertFalse(NewProjectRules.canStart(mode: .design, prompt: ""))
        XCTAssertFalse(NewProjectRules.canStart(mode: .design, prompt: " \n "))
        XCTAssertTrue(NewProjectRules.canStart(mode: .design, prompt: "x"))
        XCTAssertTrue(NewProjectRules.canStart(mode: .skeleton, prompt: ""))
        let f = Fake()
        f.model.startNewProject(prompt: "", mode: .design)
        XCTAssertTrue(f.sent.filter { $0.raw.path == "/newproject" }.isEmpty)
        XCTAssertNil(f.model.newProject)
    }

    func testSpecStatesMapToSectionContentAndButtons() {
        func state(_ spec: String) -> NewProjectState {
            var s = NewProjectState()
            s.apply(show: Self.designShow(spec: spec))
            return s
        }
        let draft = state("{\"state\":\"draft\",\"problems\":[\"missing ## Goals\"],\"why\":null}")
        XCTAssertEqual(draft.spec?.state, .draft)
        XCTAssertEqual(NewProjectWords.specState(.draft), "Draft")
        XCTAssertEqual(draft.spec?.shownProblems, ["missing ## Goals"])
        XCTAssertFalse(draft.canApproveSpec)
        var proposed = state("{\"state\":\"proposed\",\"problems\":[],\"why\":null}")
        proposed.apply(spec: "{\"state\":\"proposed\",\"text\":\"# Trail\",\"problems\":[\"stale\"]}")
        XCTAssertEqual(NewProjectWords.specState(.proposed), "Ready for your review")
        XCTAssertEqual(proposed.spec?.text, "# Trail")
        XCTAssertEqual(proposed.spec?.shownProblems, [], "problems are listed only for a draft")
        XCTAssertTrue(proposed.canApproveSpec)
        // A summary with the same state keeps the fetched text.
        proposed.apply(show: Self.designShow(spec: "{\"state\":\"proposed\",\"problems\":[]}"))
        XCTAssertEqual(proposed.spec?.text, "# Trail")
        let approved = state("{\"state\":\"approved\",\"problems\":[]}")
        XCTAssertEqual(NewProjectWords.specState(.approved), "Approved")
        XCTAssertFalse(approved.canApproveSpec)
        let stuck = state("{\"state\":\"blocked\",\"problems\":[],\"why\":\"the goal contradicts itself\"}")
        XCTAssertEqual(NewProjectWords.specState(.blocked), "Stuck")
        XCTAssertEqual(stuck.spec?.why, "the goal contradicts itself")
    }

    func testCreateWaitsForTheApprovedSpecInDesignMode() {
        var s = NewProjectState()
        s.apply(show: Self.designShow(spec: "{\"state\":\"proposed\",\"problems\":[]}"))
        XCTAssertEqual(s.createDisabledReason, "Approve the specification first")
        XCTAssertFalse(s.canCreate)
        s.apply(show: Self.designShow(spec: "{\"state\":\"approved\",\"problems\":[]}"))
        XCTAssertNil(s.createDisabledReason)
        XCTAssertTrue(s.canCreate)
        var skeleton = NewProjectState()
        skeleton.apply(show: Self.designShow(spec: "null", mode: "skeleton"))
        XCTAssertNil(skeleton.spec)
        XCTAssertTrue(skeleton.canCreate)
    }

    func testApproveFallBackAndCancelCallTheRightEndpoints() {
        let f = Fake()
        f.model.resumeNewProject(7)
        f.reply("np-show", Self.designShow(spec: "{\"state\":\"proposed\",\"problems\":[]}"))
        f.reply("np-spec", "{\"state\":\"proposed\",\"text\":\"# T\",\"problems\":[]}")
        f.model.approveNewProjectSpec()
        XCTAssertEqual(f.sent.last?.raw.path, "/newproject/7/spec/approve")
        f.reply("np-spec-approve", "{\"state\":\"approved\"}")
        XCTAssertEqual(f.sent.last?.raw.path, "/newproject/7/spec")
        f.model.fallBackNewProject()
        XCTAssertEqual(f.sent.last?.raw.path, "/newproject/7/fallback")
        f.reply("np-fallback", "{\"mode\":\"skeleton\"}")
        XCTAssertEqual(f.model.newProject?.mode, .skeleton)
        XCTAssertNil(f.model.newProject?.spec)
        // Cancel is a design-mode action: not offered after the fall back.
        f.model.cancelNewProject()
        XCTAssertNotNil(f.model.newProject)
        f.reply("np-show", Self.designShow(spec: "{\"state\":\"draft\",\"problems\":[]}"))
        f.model.cancelNewProject()
        XCTAssertEqual(f.sent.last?.raw.path, "/sessions/7/end")
        XCTAssertNil(f.model.newProject)
    }

    func testSpecNoticesRefetchAndAFallbackNoticeLeavesDesign() {
        var s = NewProjectState()
        s.apply(show: Self.designShow(spec: "{\"state\":\"draft\",\"problems\":[]}"))
        func notice(_ what: String) -> ChatMessage {
            var m = ChatMessage(id: 1, role: "system", kind: "notice", text: "")
            m.what = what
            m.metaJSON = "{}"
            return m
        }
        let r = s.apply(notices: [notice("spec")])
        XCTAssertTrue(r.contains(.spec) && r.contains(.show))
        XCTAssertTrue(s.apply(notices: [notice("plan_failed")]).contains(.plan))
        s.apply(notices: [notice("fallback")])
        XCTAssertEqual(s.mode, .skeleton)
    }

    func testPlanGroupsTasksByMilestoneAndCountsLanded() {
        var s = NewProjectState()
        s.apply(show: Self.designShow(spec: "{\"state\":\"approved\",\"problems\":[]}"))
        s.created = NewProjectCreated(json: "{\"project\":\"trail\",\"dir\":\"/r\"}")
        XCTAssertTrue(s.showsPlan)
        s.apply(plan: Self.planJSON)
        let ms = s.plan!.milestones
        XCTAssertEqual(ms.map(\.number), [1, 2])
        XCTAssertEqual(ms[0].tasks.map(\.id), [101, 102])
        XCTAssertEqual(ms[0].label, "Milestone 1: 1 of 2 landed")
        XCTAssertEqual(s.plan?.firstIteration?.landed, 1)
        XCTAssertFalse(s.canRetryPlan)
        var skeleton = NewProjectState()
        skeleton.created = s.created
        XCTAssertFalse(skeleton.showsPlan)
    }

    func testAFailedPlanOffersRetry() {
        let f = Fake()
        f.model.resumeNewProject(7)
        f.reply("np-show", Self.designShow(spec: "{\"state\":\"approved\",\"problems\":[]}",
            plan: "{\"session\":9,\"state\":\"failed\",\"why\":\"the planning session ended\",\"tasks\":[]}"))
        f.model.newProject?.created = NewProjectCreated(json: "{\"project\":\"trail\",\"dir\":\"/r\"}")
        XCTAssertEqual(f.model.newProject?.plan?.why, "the planning session ended")
        XCTAssertTrue(f.model.newProject!.canRetryPlan)
        f.model.retryNewProjectPlan()
        XCTAssertEqual(f.sent.last?.raw.path, "/newproject/7/plan/retry")
        f.model.openNewProjectPlanChat()
        XCTAssertEqual(f.model.ownerSessionDialog, 9)
    }

    func testBriefPencilFillsTheNewProjectComposerAndAsksForFocus() {
        let f = Fake()
        f.model.resumeNewProject(7)
        f.reply("np-show", Self.show)
        let summary = f.model.newProject!.brief.fields.first { $0.key == "summary" }!
        let before = f.model.chatComposer.focusRequest
        f.model.editNewProjectField(summary)
        XCTAssertEqual(f.model.chatComposer.draft, "Change the what it is from \"A hiking log\" to ")
        XCTAssertEqual(f.model.chatComposer.focusRequest, before + 1)
        XCTAssertEqual(f.model.ownerSessionDialog, 7, "the composer belongs to the New Project session")
        // A second pencil replaces the untouched suggestion.
        f.model.editNewProjectField(f.model.newProject!.brief.fields[0])
        XCTAssertEqual(f.model.chatComposer.draft, "Change the name from \"Trail\" to ")
        // What the owner typed is kept.
        f.model.chatComposer.draft += "Trailhead"
        f.model.editNewProjectField(summary)
        XCTAssertTrue(f.model.chatComposer.draft.hasPrefix("Change the name from \"Trail\" to Trailhead\n"))
        XCTAssertTrue(f.model.chatComposer.draft.hasSuffix("to "))
        XCTAssertEqual(NewProjectWords.change(field: "Folder", from: ""), "Set the folder to ")
    }
}
