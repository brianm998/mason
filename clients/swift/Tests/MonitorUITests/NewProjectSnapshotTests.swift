// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// #2118, offscreen (ImageRenderer; nothing is put on screen, no XCUITest): the New Project
/// window in four states. Renders are compared with each other, no golden files.
@MainActor
final class NewProjectSnapshotTests: XCTestCase {
    static let show = ##"""
    {"session":{"id":7},"ready":true,"brief":{"name":"Trail","summary":"A hiking log","platforms":["iOS"],"host":"local"},
     "assessment":{"placement":"local","blocking":false,"machines":[{"machine":"coordinator","verdict":"can_build_and_test","why":"Xcode is here"}]}}
    """##
    static let steps = ##"""
    {"version":1,"why":"before Create","steps":[{"n":1,"step":{"host":"coordinator","run":"touch ~/.config/mason/tokens/gh","why":"token","url":"https://github.com/settings/tokens","check":"file:~/.config/mason/tokens/gh"},"state":"done","note":"","passed":false,"check":{"status":"failed","text":"no such file"}}],"blocking":[1]}
    """##
    static let tasks = ##"""
    {"version":1,"tasks":[{"key":"a","title":"Skeleton","body":"b1","after":[]},{"key":"b","title":"Login","body":"b2","after":["a"]}]}
    """##

    private func model(_ state: NewProjectState) -> MonitorModel {
        let m = MonitorModel()
        m.isOwner = true
        m.ownerSessionDialog = 7
        m.ownerSession = OwnerSessionTranscript(json: """
        {"session":{"id":7,"kind":"newproject","state":"open","working":false,"account":"work","provider":"claude","model":"opus","access":"write",
         "messages":[{"id":1,"role":"owner","kind":"owner","text":"I want a hiking log"},
                     {"id":2,"role":"agent","kind":"agent","text":"Which platforms?"}]}}
        """)
        m.newProject = state
        return m
    }

    private func draw<V: View>(_ view: V, width: CGFloat = 1100, height: CGFloat = 700) -> [UInt8]? {
        let v = view.environment(\.chatLazy, false).environment(\.theme, Theme(dark: false, scale: 1)).frame(width: width, height: height)
        let r = ImageRenderer(content: v)
        r.scale = 1
        guard let cg = r.cgImage, cg.width > 100, cg.height > 100 else { return nil }
        return NSBitmapImageRep(cgImage: cg).representation(using: .png, properties: [:]).map { [UInt8]($0) }
    }

    private func content(_ s: NewProjectState) -> [UInt8]? {
        draw(NewProjectContent(model: model(s), state: s))
    }

    /// The right column alone: `ImageRenderer` leaves a scroll view's content empty, so pictures
    /// are compared on this.
    private func column(_ s: NewProjectState) -> [UInt8]? {
        draw(NewProjectColumn(model: model(s), state: s).frame(alignment: .topLeading), width: 420, height: 900)
    }

    private var interview: NewProjectState {
        var s = NewProjectState()
        s.apply(show: Self.show.replacingOccurrences(of: "\"ready\":true", with: "\"ready\":false"))
        return s
    }

    func testNewProjectInterviewInProgress() {
        var s = NewProjectState()
        s.session = 7
        s.apply(notices: [])
        XCTAssertNotNil(content(s))
        XCTAssertNotNil(content(interview))
        XCTAssertNotNil(column(s))
        XCTAssertNotEqual(column(s), column(interview), "the brief changes the picture")
    }

    func testNewProjectAssessmentWithABlockingMachine() {
        var s = interview
        s.apply(show: """
        {"session":{"id":7},"ready":true,"brief":{"name":"Trail"},"blocked":"no machine can test it",
         "assessment":{"blocking":true,"placement":"local","machines":[{"machine":"coordinator","verdict":"cannot","why":"no Xcode","missing":[{"what":"Xcode","how":"install it"}]}]}}
        """)
        XCTAssertTrue(s.blocked)
        XCTAssertFalse(s.canCreate)
        XCTAssertNotNil(content(s))
        XCTAssertNotEqual(column(s), column(interview))
    }

    func testNewProjectInstructionsWithAFailedFileCheck() {
        var s = interview
        s.apply(steps: NewProjectSteps(json: Self.steps)!)
        XCTAssertEqual(s.steps.steps[0].checkWords, "failed: no such file")
        let m = model(s)
        let img = draw(NewProjectInstructions(model: m, close: {}), width: 700, height: 700)
        XCTAssertNotNil(img)
        XCTAssertNotNil(content(s))
    }

    func testNewProjectInstructionsAllStepsDone() {
        var s = interview
        s.apply(steps: NewProjectSteps(json: Self.steps.replacingOccurrences(of: "\"passed\":false", with: "\"passed\":true"))!)
        XCTAssertEqual(s.steps.label, "Step done")
        let m = model(s)
        XCTAssertNotNil(draw(NewProjectInstructions(model: m, close: {}), width: 700, height: 700))
        XCTAssertNotNil(content(s))
    }

    func testNewProjectStarterTasksReview() {
        var s = interview
        s.apply(show: Self.show)
        s.apply(tasks: NewProjectTasks(json: Self.tasks)!)
        s.created = NewProjectCreated(json: "{\"project\":\"trail\",\"dir\":\"/r/trail\"}")
        s.toggleExpanded("a")
        s.toggleSelected("b")
        XCTAssertTrue(s.canApprove)
        XCTAssertNotNil(content(s))
        var closed = s
        closed.toggleExpanded("a")
        XCTAssertNotEqual(column(s), column(closed))
    }

    // MARK: design mode (offscreen)

    static func designShow(spec: String, plan: String = "null") -> String {
        "{\"session\":{\"id\":7},\"ready\":true,\"mode\":\"design\",\"spec\":\(spec),\"plan\":\(plan),\"brief\":{\"name\":\"Trail\"}}"
    }

    static let planJSON = """
    {"session":9,"state":"filed","why":null,"tasks":[
      {"id":101,"title":"Skeleton","milestone":1,"state":"landed"},
      {"id":102,"title":"Login","milestone":1,"state":"developing"},
      {"id":103,"title":"Profile","milestone":2,"state":"queued"}]}
    """

    private func design(spec: String, text: String? = nil, plan: String = "null", created: Bool = false) -> NewProjectState {
        var s = NewProjectState()
        s.apply(show: Self.designShow(spec: spec, plan: plan))
        if let t = text {
            let o: [String: Any] = ["state": "proposed", "text": t, "problems": [String]()]
            s.apply(spec: String(decoding: (try? JSONSerialization.data(withJSONObject: o)) ?? Data(), as: UTF8.self))
        }
        if created { s.created = NewProjectCreated(json: "{\"project\":\"trail\",\"dir\":\"/r/trail\"}") }
        return s
    }

    func testStartScreenInBothChoices() {
        let long = "Problem: hikers lose their logs.\n\nApproach: an iOS app with offline sync.\n\nOpen questions: which map provider?\nHow do we share trips?"
        func start(_ mode: NewProjectMode, _ prompt: String) -> [UInt8]? {
            draw(NewProjectStart(model: model(NewProjectState()), mode: .constant(mode), prompt: .constant(prompt)), width: 900, height: 700)
        }
        let d = start(.design, long)
        XCTAssertNotNil(d)
        XCTAssertNotNil(start(.skeleton, ""))
        XCTAssertNotEqual(d, start(.skeleton, ""))
        XCTAssertNotEqual(d, start(.design, ""), "the typed prompt changes the picture")
    }

    func testSpecificationInDraftProposedApprovedAndStuck() {
        let draft = design(spec: "{\"state\":\"draft\",\"problems\":[\"missing ## Goals\"]}")
        let proposed = design(spec: "{\"state\":\"proposed\",\"problems\":[]}", text: "# Trail\n\n## Problem\nLogs get lost.\n\n- one\n- two")
        let approved = design(spec: "{\"state\":\"approved\",\"problems\":[]}")
        let stuck = design(spec: "{\"state\":\"blocked\",\"problems\":[],\"why\":\"goals contradict\"}")
        let pics = [draft, proposed, approved, stuck].map { column($0) }
        for p in pics { XCTAssertNotNil(p) }
        XCTAssertEqual(Set(pics.map { $0! }).count, 4, "each state draws differently")
        XCTAssertNotNil(content(proposed))
    }

    func testPlanSectionFiledAndFailed() {
        let approved = "{\"state\":\"approved\",\"problems\":[]}"
        var filed = design(spec: approved, created: true)
        filed.apply(plan: Self.planJSON)
        let failed = design(spec: approved, plan: "{\"session\":9,\"state\":\"failed\",\"why\":\"it ended\",\"tasks\":[]}", created: true)
        let planning = design(spec: approved, plan: "{\"session\":9,\"state\":\"planning\",\"tasks\":[]}", created: true)
        let pics = [filed, failed, planning].map { column($0) }
        for p in pics { XCTAssertNotNil(p) }
        XCTAssertEqual(Set(pics.map { $0! }).count, 3)
    }
}
