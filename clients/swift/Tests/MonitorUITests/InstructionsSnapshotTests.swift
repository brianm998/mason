// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// s1685, offscreen (ImageRenderer; nothing is put on screen): the Instructions dialog's steps on
/// two hosts, with and without a revision. Set `INSTRUCTIONS_SNAPSHOT_DIR` to keep the pictures.
@MainActor
final class InstructionsSnapshotTests: XCTestCase {
    private func step(_ host: String, _ run: String, dir: String = "") -> Mason_V1_OwnerStep {
        .with { $0.host = host; $0.run = run; $0.dir = dir; $0.why = "The relay must be up."; $0.expect = "prints ok" }
    }

    private func card(version: UInt32, steps: [Mason_V1_OwnerStep]) -> Mason_V1_DecisionCard {
        .with {
            $0.ask = "How should the relay on marmot be fixed?"
            $0.hash = "h"
            $0.options = [.with { $0.label = "Restart the relay"; $0.stepsVersion = version; $0.steps = steps }]
        }
    }

    private func draw(_ name: String, _ m: MonitorModel) -> [UInt8]? {
        let s = m.instructions!
        let view = VStack(alignment: .leading, spacing: 8) {
            InstructionsHeader(state: s)
            InstructionsSteps(model: m, state: s, showPrevious: .constant(true))
        }
        .padding(16).frame(width: 640, alignment: .topLeading).background(Color.white)
        .environment(\.theme, Theme(dark: false, scale: 1))
        let r = ImageRenderer(content: view)
        r.scale = 1
        guard let cg = r.cgImage, cg.width > 100, cg.height > 100 else { return nil }
        let png = NSBitmapImageRep(cgImage: cg).representation(using: .png, properties: [:])
        if let dir = ProcessInfo.processInfo.environment["INSTRUCTIONS_SNAPSHOT_DIR"], let png {
            try? FileManager.default.createDirectory(atPath: dir, withIntermediateDirectories: true)
            try? png.write(to: URL(fileURLWithPath: dir).appendingPathComponent("\(name).png"))
        }
        return png.map { [UInt8]($0) }
    }

    private final class Box { var frames = CodeBoxFrames() }

    /// Whether the steps draw a copy icon, offscreen.
    private func copyIconWidth(_ steps: [Mason_V1_OwnerStep]) -> CGFloat {
        let m = MonitorModel()
        XCTAssertTrue(m.openInstructions(task: 7, card: card(version: 0, steps: steps), option: 0))
        let box = Box()
        let view = InstructionsSteps(model: m, state: m.instructions!, showPrevious: .constant(false))
            .frame(width: 600)
            .onPreferenceChange(CodeBoxFramesKey.self) { box.frames = $0 }
            .environment(\.theme, Theme(dark: false, scale: 1))
        let host = NSHostingView(rootView: view)
        host.frame = CGRect(x: 0, y: 0, width: 600, height: 500)
        host.layoutSubtreeIfNeeded()
        RunLoop.current.run(until: Date().addingTimeInterval(0.1))
        return box.frames.icon.width
    }

    func testAStepByHandHasNoCopyControl() {
        XCTAssertGreaterThan(copyIconWidth([step("any", "ls")]), 0)
        XCTAssertEqual(copyIconWidth([step("any", "")]), 0)
    }

    func testTheDialogRendersTwoHostsAndARevisedStep() {
        let first = [step("marmot", "security unlock-keychain login.keychain", dir: "/Users/me/git"), step("coordinator", "mason node doctor marmot")]
        let m = MonitorModel()
        XCTAssertTrue(m.openInstructions(task: 7, card: card(version: 0, steps: first), option: 0))
        m.mutateInstructions { $0.set(0, .done) }
        guard let plain = draw("plain", m) else { return XCTFail("the dialog did not render") }
        m.followInstructions(card: card(version: 1, steps: [step("marmot", "security unlock-keychain login.keychain-db", dir: "/Users/me/git"), first[1]]))
        XCTAssertTrue(m.instructions!.revised)
        guard let revised = draw("revised", m) else { return XCTFail("the revised dialog did not render") }
        XCTAssertNotEqual(plain, revised)
    }
}
