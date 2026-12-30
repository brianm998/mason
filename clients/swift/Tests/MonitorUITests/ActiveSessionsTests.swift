// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// s432, offscreen: the Active sessions panel takes no room at zero and has a row per session.
@MainActor
final class ActiveSessionsTests: XCTestCase {
    private func height(_ n: Int, features: PlatformFeatures = .mac) -> CGFloat {
        let model = MonitorModel()
        var h = Mason_V1_HeaderView()
        h.activeSessions = (0..<n).map { i in
            var s = Mason_V1_ActiveSession()
            s.id = UInt64(i + 1)
            s.label = i == 0 ? "Pipeline health" : "#\(i) A task"
            s.kind = i == 0 ? "health" : "task"
            return s
        }
        model.header = h
        let host = NSHostingView(rootView: ActiveSessionsPanel(model: model).environment(\.features, features).environment(\.theme, Theme(dark: false, scale: 1)).frame(width: 260))
        return host.fittingSize.height
    }

    func testHiddenAtZeroAndGrowingWithEachSession() {
        XCTAssertEqual(height(0), 0)
        let one = height(1), two = height(2)
        XCTAssertGreaterThan(one, 0)
        XCTAssertGreaterThan(two, one)
    }

    private func render(_ view: some View) -> CGImage? {
        let r = ImageRenderer(content: view.environment(\.theme, Theme(dark: false, scale: 1)).frame(width: 320))
        r.scale = 1
        return r.cgImage
    }

    func testAHandedOffRowAndTheSettingsSectionRenderOffscreen() {
        let model = MonitorModel()
        model.appLauncher = { _, _ in }
        func panelHeight(_ app: String) -> CGFloat {
            var s = Mason_V1_ActiveSession()
            s.id = 1
            s.label = "#4 A task"
            s.handoffApp = app
            var h = Mason_V1_HeaderView()
            h.activeSessions = [s]
            model.header = h
            let view = ActiveSessionsPanel(model: model).environment(\.features, .mac)
                .environment(\.theme, Theme(dark: false, scale: 1)).frame(width: 260)
            XCTAssertNotNil(render(view))
            return NSHostingView(rootView: view).fittingSize.height
        }
        XCTAssertGreaterThan(panelHeight("Claude"), panelHeight(""))

        let section = AgentSessionsSection(model: model)
        XCTAssertNotNil(render(section.environment(\.features, .mac)))
        for features in [PlatformFeatures.iPad, .phone] {
            let host = NSHostingView(rootView: section.environment(\.features, features).environment(\.theme, Theme(dark: false, scale: 1)))
            XCTAssertEqual(host.fittingSize.height, 0)
        }
    }

    func testIPadAndPhoneHideThePanel() {
        XCTAssertGreaterThan(height(2), 0)
        XCTAssertEqual(height(2, features: .iPad), 0)
        XCTAssertEqual(height(2, features: .phone), 0)
    }
}

/// s2349: the phone offers no open-session action where the daemon lists it.
final class PhoneActionsTests: XCTestCase {
    func testPhoneRowHasNoOpenSession() {
        let offered = ["retry", "open_session", "cancel"]
        XCTAssertFalse(ActionButtons.offered(offered, features: .phone).contains("open_session"))
        XCTAssertFalse(ActionButtons.offered(offered, features: .iPad).contains("open_session"))
        XCTAssertTrue(ActionButtons.offered(offered, features: .mac).contains("open_session"))
    }
}
