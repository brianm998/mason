// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import SwiftUI
import XCTest

@testable import MonitorCore
@testable import MonitorUI

/// Task #3777: sections that open in place move when clicked and end as before. Checked at the
/// values and at the drawn end state (ImageRenderer, offscreen), not on a clock.
@MainActor
final class DisclosureMotionTests: XCTestCase {
    private let motions = [Motion(), Motion(enabled: true), Motion(enabled: true, reduced: true)]

    private struct Drawn: Equatable {
        var width: Int
        var height: Int
        var pixels: Data
    }

    private func draw(_ view: some View, _ motion: Motion) throws -> Drawn {
        let framed = view.frame(width: 420).fixedSize(horizontal: false, vertical: true)
            .environment(\.theme, Theme(dark: false, scale: 1))
            .environment(\.motion, motion)
        let image = try XCTUnwrap(ImageRenderer(content: framed).cgImage)
        return Drawn(width: image.width, height: image.height, pixels: try XCTUnwrap(image.dataProvider?.data) as Data)
    }

    /// `view` drawn with motion `m` is exactly its drawing without motion. Once in a process, at any
    /// drawing, the renderer's result for the same view changes by 1/255 in a few pixels (s4675), so
    /// where `before` was drawn too early the drawing made just after must be the same.
    private func checkSame(_ view: some View, _ m: Motion, _ before: Drawn, _ name: String) throws {
        let moved = try draw(view, m)
        if moved != before { XCTAssertEqual(moved, try draw(view, Motion()), name) }
    }

    /// Closed and open differ, open is taller unless said, and motion changes neither.
    private func check(_ name: String, taller: Bool = true, _ view: (Bool) -> some View) throws {
        let closed = try draw(view(false), Motion())
        let open = try draw(view(true), Motion())
        XCTAssertNotEqual(closed, open, name)
        if taller { XCTAssertGreaterThan(open.height, closed.height, name) }
        for m in motions {
            try checkSame(view(false), m, closed, "\(name) closed \(m)")
            try checkSame(view(true), m, open, "\(name) open \(m)")
        }
    }

    func testAClickOpensAndClosesWithMotionOnOffAndReduced() {
        for m in motions {
            var flag = false
            let binding = Binding(get: { flag }, set: { flag = $0 })
            m.toggle(binding)
            XCTAssertTrue(flag, "\(m)")
            m.toggle(binding)
            XCTAssertFalse(flag, "\(m)")
        }
    }

    func testTheChatToolLineAndThePhoneSection() throws {
        let message = ChatMessage(id: 1, role: "tool", text: "Read a file")
        try check("tool line") { ChatToolLine(message: message, open: $0) }
        try check("phone section") { PhoneCollapsibleSection("Plan", open: $0) { Text("body") } }
    }

    func testOtherActionsAndReject() throws {
        let m = MonitorModel()
        m.connected = true
        m.isOwner = true
        var row = TaskRow()
        row.id = 9
        row.state = "failed"
        row.allowedActions = ["retry", "cancel", "defer", "skip_test"]
        let page = FailedPage.card
        XCTAssertTrue(row.allowedActions.contains { page.hidesUnderOther($0) })
        try check("other actions", taller: false) { ActionButtons(model: m, row: row, failedPage: page, otherOpen: $0) }
        var approval = Mason_V1_Approval()
        approval.waitingFor = "Approve the change"
        try check("reject") { ApprovalView(model: m, task: 9, approval: approval, rejecting: $0) }
    }

    func testCpuMoreAndThePreviousInstructions() throws {
        let m = MonitorModel()
        var usage = Mason_V1_CpuUsage()
        usage.cores = 8
        usage.sampledMs = 1
        usage.shares = (1...10).map { i in
            var share = Mason_V1_CpuShare()
            share.kind = "task"
            share.task = UInt64(i)
            share.label = "#\(i)"
            share.permille = 10
            return share
        }
        let layout = try XCTUnwrap(cpuLayout(usage, nowMs: 1, colors: [:]))
        XCTAssertFalse(layout.more.isEmpty)
        try check("cpu more") { open in
            CpuSectionBody(model: m, layout: layout, chart: nil, expanded: .constant(open), tip: .constant(nil))
        }
        var step = Mason_V1_OwnerStep()
        step.host = "coordinator"
        step.run = "true"
        var option = Mason_V1_CardOption()
        option.label = "A"
        option.steps = [step]
        option.stepsVersion = 1
        var card = Mason_V1_DecisionCard()
        card.ask = "Run it"
        card.options = [option]
        var state = try XCTUnwrap(InstructionsState(task: 1, card: card, option: 0))
        var second = step
        second.run = "false"
        XCTAssertTrue(state.update(version: 2, steps: [second]))
        try check("previous instructions") { open in
            InstructionsSteps(model: m, state: state, showPrevious: .constant(open))
        }
    }

    func testTheStarterTasks() throws {
        let m = MonitorModel()
        let tasks = try XCTUnwrap(NewProjectTasks(json: NewProjectSnapshotTests.tasks))
        try check("starter tasks") { open in
            var state = NewProjectState()
            state.apply(tasks: tasks)
            if open { state.toggleExpanded("a") }
            return StarterTasksSection(model: m, state: state, edit: { _, _ in })
        }
    }

    func testOpeningAChatRowDoesNotFollowToTheEnd() {
        var gate = ChatScrollGate()
        let before = ChatScrollMetrics(offset: 100, content: 400)
        let grown = ChatScrollMetrics(offset: 100, content: 460)
        var control = gate
        XCTAssertTrue(control.shouldScroll(from: before, to: grown), "growth from the agent is followed")
        ChatScrollHold { gate.begin(at: before.content) }.action()
        XCTAssertFalse(gate.shouldScroll(from: before, to: grown), "the first frame of the opening row")
        XCTAssertFalse(gate.shouldScroll(from: grown, to: ChatScrollMetrics(offset: 100, content: 520)), "and the next")
        gate.settled()
        XCTAssertTrue(gate.shouldScroll(from: ChatScrollMetrics(offset: 100, content: 520), to: ChatScrollMetrics(offset: 100, content: 540)), "following resumes")
    }
}
