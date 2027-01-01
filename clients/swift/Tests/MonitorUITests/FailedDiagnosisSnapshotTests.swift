// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MasonTokens
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// #1046: a failed task's page with a diagnosis card, rendered offscreen (ImageRenderer) for
/// review. Set `DIAGNOSIS_SNAPSHOT_DIR` to keep the pictures. Nothing appears on screen.
@MainActor
final class FailedDiagnosisSnapshotTests: XCTestCase {
    private func detail(card: Bool, running: Bool) -> TaskDetailView {
        var d = TaskDetailView()
        d.row = .with {
            $0.id = 9; $0.key = "#9"; $0.title = "Fix the thing"; $0.project = "mason"; $0.state = "failed"
            $0.allowedActions = (card ? ["answer"] : []) + ["retry", "cancel", "open_session"] + (card || running ? [] : ["diagnose"])
            $0.diagnosis = card ? "ready" : running ? "running" : ""
        }
        d.failure = "step develop: the build failed"
        if card {
            d.card = .with {
                $0.ask = "How should #9 go on?"
                $0.why = "The test relies on the clock; it fails when the machine is busy."
                $0.options = [
                    .with { $0.label = "Retry with a note to drop the timing assertion"; $0.recommended = true },
                    .with { $0.label = "Cancel the task" },
                ]
                $0.hash = "h"; $0.origin = "agent"
            }
        }
        if running { d.diagnosisRunning = .with { $0.startedMs = 1_000; $0.ranOn = "Opus medium" } }
        return d
    }

    func testAFailedPageWithADiagnosisCardRendersOffscreen() {
        for (card, running) in [(true, false), (false, true), (false, false)] {
            let m = MonitorModel()
            m.taskDetail = detail(card: card, running: running)
            let view = TaskDetailPage(model: m, id: 9).environment(\.theme, Theme(dark: false, scale: 1))
                .frame(width: 700, height: 600).background(Color.white)
            let r = ImageRenderer(content: view)
            r.scale = 2
            guard let cg = r.cgImage else { return XCTFail("no picture for card=\(card) running=\(running)") }
            if let dir = ProcessInfo.processInfo.environment["DIAGNOSIS_SNAPSHOT_DIR"],
               let png = NSBitmapImageRep(cgImage: cg).representation(using: .png, properties: [:]) {
                try? FileManager.default.createDirectory(atPath: dir, withIntermediateDirectories: true)
                try? png.write(to: URL(fileURLWithPath: dir).appendingPathComponent("failed-\(card ? "card" : running ? "diagnosing" : "buttons").png"))
            }
        }
    }

    /// Task 4302: the card of an answered question that waits, on the task page and as the
    /// phone's entry. Set `DIAGNOSIS_SNAPSHOT_DIR` to keep the pictures.
    func testACardThatWaitsRendersOffscreen() {
        let m = MonitorModel()
        m.connected = true
        m.isOwner = true
        let c = Mason_V1_DecisionCard.with {
            $0.ask = "Hold this task until the other task's fix lands?"
            $0.why = "The red test belongs to another task, which already has a fix on its way."
            $0.hash = "w"; $0.origin = "agent"
            $0.options = [
                .with { $0.label = "Hold this task until #4554 lands, then resubmit unchanged, without changing the code here or asking for a waiver"; $0.recommended = true },
                .with { $0.label = "Change the code here" },
            ]
            $0.waiting = .with { $0.option = 1; $0.tasks = [4554, 4560]; $0.text = "Option 1 chosen, waits for #4554, #4560 to land" }
        }
        var other = c
        other.waiting.option = 2
        let views: [(String, AnyView, CGFloat)] = [
            ("waiting-card-wide", AnyView(DecisionCardView(model: m, task: 9, card: c)), 700),
            ("waiting-card-narrow", AnyView(DecisionCardView(model: m, task: 9, card: c)), 360),
            ("waiting-card-second", AnyView(DecisionCardView(model: m, task: 9, card: other)), 700),
            ("waiting-phone-entry", AnyView(PhoneDecisionEntry(model: m, task: 9, card: c)), 360),
        ]
        for dark in [false, true] {
            for (name, v, width) in views {
                let view = v.padding(12).environment(\.theme, Theme(dark: dark, scale: 1))
                    .frame(width: width).background(dark ? Color.black : Color.white)
                let r = ImageRenderer(content: view)
                r.scale = 2
                guard let cg = r.cgImage else { return XCTFail("no picture for \(name)") }
                if let dir = ProcessInfo.processInfo.environment["DIAGNOSIS_SNAPSHOT_DIR"],
                   let png = NSBitmapImageRep(cgImage: cg).representation(using: .png, properties: [:]) {
                    try? FileManager.default.createDirectory(atPath: dir, withIntermediateDirectories: true)
                    try? png.write(to: URL(fileURLWithPath: dir).appendingPathComponent("\(name)\(dark ? "-dark" : "").png"))
                }
            }
        }
    }

    func testAFailedPageWithARefusalAndAPendingAnswerRendersOffscreen() {
        let m = MonitorModel()
        m.connected = true
        m.isOwner = true
        m.taskDetail = detail(card: true, running: false)
        m.sender = { _ in }
        m.answer(task: 9, "1", cardHash: "h")
        m.lastResult = "weekly filing cap reached"
        let view = TaskDetailPage(model: m, id: 9).environment(\.theme, Theme(dark: false, scale: 1))
            .frame(width: 700, height: 600).background(Color.white)
        let r = ImageRenderer(content: view)
        r.scale = 2
        XCTAssertNotNil(r.cgImage)
    }

    func testACardWithOneOwnerAndTwoMasonOptionsRendersOffscreen() {
        let m = MonitorModel()
        m.connected = true
        m.isOwner = true
        let c = Mason_V1_DecisionCard.with {
            $0.ask = "Who does the marmot runs?"
            $0.hash = "own"
            $0.options = [
                .with { $0.label = "Open an owner session to do the runs by hand"; $0.who = "owner" },
                .with { $0.label = "Retry from explore"; $0.who = "mason"; $0.recommended = true },
                .with { $0.label = "Cancel the task"; $0.who = "mason" },
            ]
        }
        let view = DecisionCardView(model: m, task: 9, card: c).environment(\.theme, Theme(dark: false, scale: 1))
            .frame(width: 700, height: 400).background(Color.white)
        let r = ImageRenderer(content: view)
        r.scale = 2
        XCTAssertNotNil(r.cgImage)
    }
}
