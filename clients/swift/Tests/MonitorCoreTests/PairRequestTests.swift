// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest

@testable import MonitorCore

/// Phone-initiated pairing: the banner on the owner's monitor, its commands, and the phone's
/// waiting state. Pure; no window.
@MainActor
final class PairRequestTests: XCTestCase {
    let fp = String(repeating: "ab", count: 32)
    var service: ResolvedService {
        ResolvedService(record: ServiceRecord(instance: "MASON on studio", proto: 1, fingerprint: fp, version: "1"), host: "192.168.1.5", port: 7424)
    }

    private func model(owner: Bool) -> MonitorModel {
        let m = MonitorModel(preferences: MemoryPreferences())
        m.connected = true
        m.isOwner = owner
        var b = Mason_V1_Banner()
        b.kind = "pair_request"
        b.level = "action"
        b.text = "Allow 'Ann' to pair a phone?"
        b.target = "mason://pair-request/7"
        var h = HeaderView()
        h.banners = [b]
        m.header = h
        return m
    }

    func testTheBannerIsARowOnAnOwnerMonitorAndClearsWithTheDaemonsBanner() {
        let m = model(owner: true)
        let rows = m.notificationRows()
        XCTAssertEqual(rows.count, 1)
        XCTAssertEqual(rows[0].daemonKind, "pair_request")
        XCTAssertEqual(rows[0].uiID, "pair-request:7")
        XCTAssertNil(rows[0].button)
        m.header = HeaderView()
        XCTAssertTrue(m.notificationRows().isEmpty)
    }

    func testAViewerMonitorHasNoRowToAnswer() {
        XCTAssertTrue(model(owner: false).notificationRows().isEmpty)
    }

    func testTheIdAndTheCommandBodies() {
        XCTAssertEqual(PairRequest.id(target: "mason://pair-request/42"), 42)
        XCTAssertNil(PairRequest.id(target: "mason://landing"))
        XCTAssertNil(PairRequest.id(target: "mason://pair-request/x"))
        XCTAssertEqual(PairRequest.allowPath(42), "/pair/requests/42/allow")
        XCTAssertEqual(PairRequest.denyPath(42), "/pair/requests/42/deny")
        XCTAssertEqual(PairRequest.allowBody(role: "owner"), "{\"role\":\"owner\"}")
        XCTAssertEqual(PairRequest.allowBody(role: "anything"), "{\"role\":\"viewer\"}")
    }

    func testTheNameIsCutAndCleaned() {
        XCTAssertEqual(PairRequest.cleanName("Ann\u{7}\n's phone"), "Ann's phone")
        XCTAssertEqual(PairRequest.cleanName(String(repeating: "x", count: 100)).count, 60)
        XCTAssertEqual(PairRequest.cleanName("\n"), "device")
    }

    func testTheWaitingStateAndItsEnds() {
        var s = PairingScreenState()
        XCTAssertNotNil(s.beginRequest(service))
        XCTAssertTrue(s.waiting)
        XCTAssertEqual(s.chosen?.record.instance, "MASON on studio")
        XCTAssertNil(s.beginRequest(service), "one request at a time")
        s.cancelRequest()
        XCTAssertFalse(s.waiting)
        XCTAssertNil(s.error)

        _ = s.beginRequest(service)
        s.requestAnswered(code: "12345678")
        XCTAssertFalse(s.waiting)
        XCTAssertEqual(s.code, "12345678")
        XCTAssertTrue(s.canSubmit, "the code pairs through the ordinary path")

        _ = s.beginRequest(service)
        s.requestFailed(PairingError.refused(403, "no"))
        XCTAssertFalse(s.waiting)
        XCTAssertEqual(s.error, "The owner declined this request.")
    }
}
