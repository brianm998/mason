// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import Observation
import XCTest

@testable import MonitorCore

/// The New Project window opened blank after the monitor restarted itself: the scene was built
/// before any main window had registered, and nothing asked again once one did.
@MainActor
final class NewProjectModelPinTests: XCTestCase {
    func testNoModelUntilAWindowOpensThenTheWindowIsToldAndHasOne() {
        let r = WindowRegistry()
        let pin = NewProjectModelPin(registry: r)
        var told = false
        withObservationTracking({ _ = pin.model }, onChange: { told = true })
        XCTAssertNil(pin.model)
        XCTAssertFalse(told)
        let w = r.open()
        XCTAssertTrue(told, "a window opening must re-draw the New Project window")
        XCTAssertTrue(pin.model === w.model)
    }

    func testFocusChangesDoNotSwapTheModelUnderTheOwner() {
        let r = WindowRegistry()
        let a = r.open()
        let b = r.open()
        let pin = NewProjectModelPin(registry: r)
        r.focus(a)
        XCTAssertTrue(pin.model === a.model)
        r.focus(b)
        XCTAssertTrue(pin.model === a.model)
    }

    func testClosingThePinnedWindowMovesToAnotherAndLastCloseEmpties() {
        let r = WindowRegistry()
        let a = r.open()
        let b = r.open()
        let pin = NewProjectModelPin(registry: r)
        XCTAssertTrue(pin.model === a.model)
        r.close(a)
        XCTAssertTrue(pin.model === b.model)
        r.close(b)
        XCTAssertNil(pin.model)
    }

    private func session(_ id: UInt64, kind: String) -> Mason_V1_ActiveSession {
        var s = Mason_V1_ActiveSession()
        s.id = id
        s.kind = kind
        return s
    }

    func testAnOpenNewProjectSessionIsResumedWhenTheWizardHasNoState() {
        let m = MonitorModel()
        m.isOwner = true
        XCTAssertNil(m.resumableNewProjectSession)
        var h = HeaderView()
        h.activeSessions = [session(3, kind: "task"), session(9, kind: "newproject")]
        m.header = h
        XCTAssertEqual(m.resumableNewProjectSession, 9)
        m.resumeNewProjectIfOpen()
        XCTAssertEqual(m.newProject?.session, 9)
        XCTAssertNil(m.resumableNewProjectSession, "already showing it")
    }

    func testNothingToResumeForANonOwnerOrWithoutASession() {
        let m = MonitorModel()
        var h = HeaderView()
        h.activeSessions = [session(9, kind: "newproject")]
        m.header = h
        XCTAssertNil(m.resumableNewProjectSession, "read-only monitor")
        m.isOwner = true
        h.activeSessions = [session(3, kind: "task")]
        m.header = h
        XCTAssertNil(m.resumableNewProjectSession)
    }
}
