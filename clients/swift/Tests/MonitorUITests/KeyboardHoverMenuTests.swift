// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// s2366: the iPad keyboard table, the release gate, the task menu; all pure or offscreen.
@MainActor
final class KeyboardHoverMenuTests: XCTestCase {
    func testShortcutTableIsUniqueAndComplete() {
        let all = KeyboardCommands.all
        let keys = all.map { "\($0.command)\($0.key)" }
        XCTAssertEqual(Set(keys).count, keys.count)
        for k in ["f", "[", "]", "1", "2", "3", "4", "5", "6"] {
            XCTAssertTrue(all.contains { $0.key == k && $0.command }, k)
        }
        XCTAssertTrue(all.contains { $0.key == "escape" && !$0.command })
        XCTAssertEqual(KeyboardCommands.sidebarPages.count, 6)
    }

    func testReleaseActionsDecideReadOnly() {
        XCTAssertTrue(PlatformFeatures.phone.releasesReadOnly())
        XCTAssertFalse(PlatformFeatures.iPad.releasesReadOnly())
        XCTAssertFalse(PlatformFeatures.mac.releasesReadOnly())
        XCTAssertTrue(PlatformFeatures.mac.releasesReadOnly(override: true))
    }

    func testMenuItemsFollowCanActAndAllowedActions() {
        XCTAssertEqual(TaskMenu.items(canAct: false, allowedActions: ["land_now", "cancel"]), [.open, .copyId, .copyLink])
        XCTAssertEqual(TaskMenu.items(canAct: true, allowedActions: ["land_now", "cancel"]), [.open, .landNow, .cancel, .copyId, .copyLink])
        XCTAssertEqual(TaskMenu.items(canAct: true, allowedActions: ["cancel"]), [.open, .cancel, .copyId, .copyLink])
        XCTAssertEqual(TaskMenu.items(canAct: true, allowedActions: []), [.open, .copyId, .copyLink])
        XCTAssertEqual(TaskMenu.link(id: 7), "mason://task/7")
    }

    func testCardWithMenuRendersAtItsBox() throws {
        var c = TaskCardContent()
        c.id = 4; c.key = "#4"; c.project = "web"; c.title = "A task"; c.status = "running"
        let r = ImageRenderer(content: TaskCard(content: c, size: .m).environment(\.theme, Theme(dark: false, scale: 1)))
        r.scale = 1
        let rep = NSBitmapImageRep(cgImage: try XCTUnwrap(r.cgImage))
        XCTAssertEqual(CGFloat(rep.pixelsWide), TaskCardSize.m.box.width)
        XCTAssertEqual(CGFloat(rep.pixelsHigh), TaskCardSize.m.box.height)
    }
}
