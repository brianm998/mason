// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import MonitorCore

/// Task 3058: each desktop window has its own model; only the primary speaks.
@MainActor
final class WindowsTests: XCTestCase {
    private final class CountingSink: SpeechSink {
        var sounds = 0
        func play(sound: String, volume: Double, then: @escaping () -> Void) { sounds += 1; then() }
        func speak(_ sentence: String, voice: String, volume: Double, then: @escaping () -> Void) { then() }
        func stop() {}
        func voices() -> [String] { [] }
    }

    func testNavigatingOneWindowLeavesTheOtherAlone() {
        let r = WindowRegistry()
        let a = r.open().model
        let b = r.open(from: a).model
        a.go(.landing)
        a.go(.timeline)
        XCTAssertEqual(b.page, .home)
        XCTAssertFalse(b.canGoBack)
        b.go(.health)
        XCTAssertEqual(a.page, .timeline)
        XCTAssertTrue(a.canGoBack)
        a.goBack()
        XCTAssertEqual(a.page, .landing)
        XCTAssertEqual(b.page, .health)
    }

    func testANewWindowOpensOnTheOpenersPageAndProject() {
        let r = WindowRegistry()
        let a = r.open().model
        a.project = "mason"
        a.go(.landing)
        let b = r.open(from: a).model
        XCTAssertEqual(b.page, .landing)
        XCTAssertEqual(b.project, "mason")
        b.project = "star"
        XCTAssertEqual(a.project, "mason")
    }

    func testEachWindowSubscribesWithItsOwnProjectAndView() {
        let r = WindowRegistry()
        let a = r.open().model
        let b = r.open().model
        a.project = "mason"
        a.go(.landing)
        b.project = "star"
        b.go(.timeline)
        let sa = MonitorConnection.subscribe(for: a)
        let sb = MonitorConnection.subscribe(for: b)
        XCTAssertEqual(sa.project, "mason")
        XCTAssertEqual(sb.project, "star")
        XCTAssertTrue(sa.views.contains(.landing))
        XCTAssertFalse(sb.views.contains(.landing))
        XCTAssertTrue(sb.views.contains(.timeline))
    }

    func testPerWindowKeysDoNotCollideAndTextScaleIsShared() {
        let shared = MemoryPreferences()
        let r = WindowRegistry(shared: shared)
        let a = r.open().model
        let b = r.open().model
        a.setSidebarWidth(340)
        b.setSidebarWidth(420)
        a.toggleSidebar()
        XCTAssertEqual(a.sidebarWidth, 340)
        XCTAssertEqual(b.sidebarWidth, 420)
        XCTAssertTrue(a.sidebarHidden)
        XCTAssertFalse(b.sidebarHidden)
        // The primary keeps the stored keys; the secondary never writes them.
        XCTAssertEqual(shared.double(MonitorModel.Keys.sidebarWidth), 340)
        XCTAssertEqual(shared.bool(MonitorModel.Keys.sidebarHidden), true)
        XCTAssertEqual(b.setLandingCardWidth(500, for: "p"), 500)
        XCTAssertNotEqual(a.landingCardWidth("p"), 500)
        // Text scale is shared: a window opened later starts from what the first chose.
        a.zoomIn()
        XCTAssertEqual(shared.double(MonitorModel.Keys.scale), a.textScale)
        XCTAssertEqual(r.open().model.textScale, a.textScale)
        b.zoomIn()
        XCTAssertEqual(shared.double(MonitorModel.Keys.scale), b.textScale)
    }

    func testOnlyThePrimarySpeaksAndTheNextOneTakesOver() {
        let sink = CountingSink()
        var chimes = 0
        let r = WindowRegistry(voice: sink, chime: { chimes += 1 })
        let w1 = r.open()
        let w2 = r.open()
        let w3 = r.open()
        XCTAssertTrue(w1.model.announcer.sink === sink)
        XCTAssertFalse(w2.model.announcer.sink === sink)
        XCTAssertNil(w2.model.onAttention)
        XCTAssertTrue(w1.model.claimsToSpeak)
        XCTAssertFalse(w2.model.claimsToSpeak)
        w1.model.onAttention?()
        XCTAssertEqual(chimes, 1)
        r.close(w1)
        XCTAssertTrue(r.isPrimary(w2))
        XCTAssertTrue(w2.model.announcer.sink === sink)
        XCTAssertTrue(w2.model.claimsToSpeak)
        XCTAssertNotNil(w2.model.onAttention)
        XCTAssertFalse(w3.model.announcer.sink === sink)
        XCTAssertNil(w3.model.onAttention)
    }

    func testRoleChangesAreReported() {
        let r = WindowRegistry()
        var log: [Bool] = []
        r.roleChanged = { _, primary in log.append(primary) }
        let w1 = r.open()
        _ = r.open()
        XCTAssertEqual(log, [true])
        r.close(w1)
        XCTAssertEqual(log, [true, false, true])
    }

    func testMostRecentlyFocusedWindow() {
        let r = WindowRegistry()
        let w1 = r.open()
        let w2 = r.open()
        XCTAssertTrue(r.lastFocused === w1)
        r.focus(w2)
        XCTAssertTrue(r.lastFocused === w2)
        r.close(w2)
        XCTAssertTrue(r.lastFocused === w1)
    }

    func testMenuCommandsActOnTheFocusedWindowsModel() {
        let r = WindowRegistry()
        let a = r.open().model
        let b = r.open().model
        a.go(.landing)
        b.go(.timeline)
        // The focused value is b's model: Back goes in b only.
        WindowCommand.back.perform(on: b)
        XCTAssertEqual(b.page, .home)
        XCTAssertEqual(a.page, .landing)
        WindowCommand.toggleSidebar.perform(on: a)
        XCTAssertTrue(a.sidebarHidden)
        XCTAssertFalse(b.sidebarHidden)
        WindowCommand.home.perform(on: a)
        XCTAssertEqual(a.page, .home)
        // No focused window: nothing happens and the item is disabled.
        WindowCommand.back.perform(on: nil)
        XCTAssertFalse(WindowCommand.back.isEnabled(on: nil))
        XCTAssertTrue(WindowCommand.forward.isEnabled(on: b))
    }
}
