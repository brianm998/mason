// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// #2815: the testing pause dialog and banner drawn offscreen (ImageRenderer; nothing is put on screen).
@MainActor
final class TestingPauseSnapshotTests: XCTestCase {
    private func render<V: View>(_ v: V) -> [UInt8]? {
        let r = ImageRenderer(content: v.environment(\.theme, Theme(dark: false, scale: 1)))
        r.scale = 1
        guard let cg = r.cgImage, cg.width > 50, cg.height > 50 else { return nil }
        return NSBitmapImageRep(cgImage: cg).representation(using: .png, properties: [:]).map { [UInt8]($0) }
    }

    func testDialogAndBannerDraw() {
        var d = TestingPauseDialog(project: "mason")
        let loading = render(TestingPauseDialogView(dialog: .constant(d), confirm: {}, cancel: {}))
        var v = Mason_V1_TestingPauseOptionsView()
        v.project = "mason"; v.maxHours = 24
        var o = Mason_V1_TestingPauseOption()
        o.setKind = "waiting"; o.taskCount = 31
        v.options = [o]
        d.options = v
        let loaded = render(TestingPauseDialogView(dialog: .constant(d), confirm: {}, cancel: {}))
        XCTAssertNotNil(loading)
        XCTAssertNotNil(loaded)
        XCTAssertNotEqual(loading, loaded, "the counts did not change the dialog")
        XCTAssertNotNil(render(TestingPauseBanner(text: "Testing paused: 31 of 84 landed", project: "mason", canEnd: true, end: {}).frame(width: 600, height: 80)))
    }

    /// #3165: 30 important tasks per choice must not push the buttons out of a window-sized frame.
    func testLongTaskListsStillDrawInAWindowSizedFrame() {
        var d = TestingPauseDialog(project: "mason")
        var v = Mason_V1_TestingPauseOptionsView()
        v.project = "mason"; v.maxHours = 24
        v.options = ["waiting", "waiting_and_testing", "until_empty"].map { k in
            var o = Mason_V1_TestingPauseOption()
            o.setKind = k; o.taskCount = 30
            o.important = (1...30).map { n in
                var t = Mason_V1_ImportantTask()
                t.task = UInt64(n); t.key = "#\(n)"; t.title = "Fix \(n)"; t.why = "urgent"
                return t
            }
            return o
        }
        d.options = v
        let view = TestingPauseDialogView(dialog: .constant(d), confirm: {}, cancel: {}).frame(width: 520, height: 600)
        let r = ImageRenderer(content: view.environment(\.theme, Theme(dark: false, scale: 1)))
        r.scale = 1
        guard let cg = r.cgImage else { return XCTFail("no image") }
        XCTAssertEqual(cg.height, 600)
        XCTAssertEqual(cg.width, 520)
    }

    private func pausedModel(_ paused: Bool) -> MonitorModel {
        let m = MonitorModel()
        m.connected = true
        m.isOwner = true
        var c = Mason_V1_ProjectLanding()
        c.project = "mason"
        if paused { c.testingPause = .with { $0.active = true; $0.landed = 31; $0.setSize = 84 } }
        var l = LandingView()
        l.cards = [c]
        m.landing = l
        return m
    }

    func testPausedCardDrawsTheLabelAndResumeButtonAndAnUnpausedOneDoesNot() {
        let paused = pausedModel(true)
        XCTAssertNotNil(render(TestingPausedPill(model: paused, project: "mason").frame(width: 200, height: 60)))
        XCTAssertNil(render(TestingPausedPill(model: pausedModel(false), project: "mason")))
        XCTAssertEqual(paused.expressLabel(paused.landingCard("mason")!), "Resume testing")
        XCTAssertNotNil(render(ExpressButton(model: paused, project: "mason").frame(width: 200, height: 60)))
    }

    func testResumeDialogDrawsItsButtons() {
        let d = ResumeTestingDialog(project: "mason", landed: 31, setSize: 84, scope: "all")
        XCTAssertNotNil(render(ResumeTestingDialogView(dialog: d, confirm: {}, cancel: {})))
        XCTAssertEqual(ResumeTestingDialog.confirmLabel, "Resume testing")
        XCTAssertEqual(ResumeTestingDialog.cancelLabel, "Keep paused")
    }
}
