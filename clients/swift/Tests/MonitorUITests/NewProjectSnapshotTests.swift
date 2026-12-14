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
}
