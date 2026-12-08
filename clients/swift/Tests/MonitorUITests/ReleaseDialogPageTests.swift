// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// #1701: the Release now dialog and the plan picker drawn offscreen (ImageRenderer).
@MainActor
final class ReleaseDialogPageTests: XCTestCase {
    private func draws<V: View>(_ v: V) -> Bool {
        let r = ImageRenderer(content: v.environment(\.theme, Theme(dark: false, scale: 1)).frame(width: 600, height: 700))
        r.scale = 1
        return r.cgImage != nil
    }

    private func model(owner: Bool) -> (MonitorModel, Mason_V1_TrainReleases) {
        let m = MonitorModel()
        m.isOwner = owner
        m.project = "app"
        let t = Mason_V1_TrainReleases.with {
            $0.name = "app"; $0.setup = .setupConfigured
            $0.next = .with { $0.defaultVersion = "3.0.4"; $0.build = 9 }
        }
        return (m, t)
    }

    func testDialogDrawsWithTheDefaultVersion() {
        let (m, t) = model(owner: true)
        m.openReleaseDialog(train: t)
        XCTAssertEqual(m.releaseDialog?.version, "3.0.4")
        XCTAssertTrue(draws(ReleaseDialogView(model: m, state: m.releaseDialog!)))
    }

    func testViewerDialogAndPickerDrawDisabled() {
        let (m, t) = model(owner: false)
        m.openReleaseDialog(train: t)
        XCTAssertFalse(ReleaseDialog.canBuild(m.releaseDialog!, canAct: m.canAct))
        XCTAssertTrue(draws(ReleaseDialogView(model: m, state: m.releaseDialog!)))
        m.openReleasePlan(train: "app", tasks: [1])
        XCTAssertFalse(ReleasePlans.canCreate(m.releasePlan!, canAct: m.canAct))
        XCTAssertTrue(draws(ReleasePlanPicker(model: m, state: m.releasePlan!)))
    }
}
