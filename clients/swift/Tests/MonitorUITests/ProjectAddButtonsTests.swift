// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// #2335, offscreen (ImageRenderer; nothing is put on screen, no XCUITest): the top bar's two
/// labelled buttons. Renders are compared with each other, no golden files.
@MainActor
final class ProjectAddButtonsTests: XCTestCase {
    private func model(owner: Bool) -> MonitorModel {
        let m = MonitorModel()
        m.isOwner = owner
        return m
    }

    private func draw(_ m: MonitorModel, scale: Double = 1) -> [UInt8]? {
        let v = HStack { ProjectAddButtons(model: m) }
            .environment(\.theme, Theme(dark: false, scale: scale))
            .padding(8)
        let r = ImageRenderer(content: v)
        r.scale = 1
        guard let cg = r.cgImage, cg.width > 20, cg.height > 10 else { return nil }
        return NSBitmapImageRep(cgImage: cg).representation(using: .png, properties: [:]).map { [UInt8]($0) }
    }

    func testLabels() {
        XCTAssertEqual(NewProjectWords.addExistingButton, "Add Existing Project")
        XCTAssertEqual(NewProjectWords.newProjectButton, "New Project")
    }

    func testBothButtonsDrawAtBothTextScales() {
        for scale in [1.0, 1.4] {
            XCTAssertNotNil(draw(model(owner: true), scale: scale), "scale \(scale)")
        }
        XCTAssertNotEqual(draw(model(owner: true), scale: 1), draw(model(owner: true), scale: 1.4))
    }

    func testNothingDrawnWhenTheOwnerCannotAct() {
        let m = model(owner: false)
        XCTAssertFalse(m.canAddProject)
        XCTAssertNil(draw(m))
    }

    func testNewProjectDisabledWhenItCannotStart() {
        let m = model(owner: true)
        XCTAssertTrue(m.canAddProject)
        XCTAssertEqual(m.canStartNewProject, m.canAddProject)
        // Both gates are `canAct`, so a read-only monitor shows neither button.
        m.readOnlyReason = "read only"
        XCTAssertFalse(m.canAddProject)
        XCTAssertFalse(m.canStartNewProject)
    }
}
