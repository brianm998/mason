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
        s.requestAnswered(.allowed(role: "viewer"))
        XCTAssertFalse(s.waiting)
        XCTAssertEqual(s.path, .scan)
        XCTAssertEqual(s.notice, "Allowed. Scan the QR code now showing on your Mac.")
        XCTAssertEqual(s.code, "")
        XCTAssertFalse(s.canSubmit, "no code comes back; the QR carries it")

        _ = s.beginRequest(service)
        s.requestFailed(PairingError.refused(403, "no"))
        XCTAssertFalse(s.waiting)
        XCTAssertEqual(s.error, "The owner declined this request.")
    }

    func testAnAnswerWithACodeIsNeverUsedAndSaysToUpdate() {
        XCTAssertEqual(PairRequest.answer(["code": "12345678", "role": "owner"]), .updateNeeded)
        XCTAssertEqual(PairRequest.answer(["allowed": true, "scan": true, "code": "12345678"]), .updateNeeded)
        XCTAssertEqual(PairRequest.answer(["allowed": true, "scan": true, "role": "owner"]), .allowed(role: "owner"))
        XCTAssertNil(PairRequest.answer([:]))
        var s = PairingScreenState()
        _ = s.beginRequest(service)
        s.requestAnswered(.updateNeeded)
        XCTAssertEqual(s.path, .scan)
        XCTAssertEqual(s.code, "")
        XCTAssertFalse(s.canSubmit)
        XCTAssertEqual(s.error, "Update MASON on the Mac, then scan the QR code from Settings > Devices > Pair a device…")
    }

    func testTheScanAndNearbyHelpStrings() {
        XCTAssertTrue(PairingScreenState.scanHelp.contains("MASON > Settings > Devices > Pair a device…"))
        XCTAssertTrue(PairingScreenState.scanHelp.contains("`mason pair`"))
        XCTAssertTrue(PairingScreenState.noCameraText.contains(PairingScreenState.scanHelp))
        XCTAssertNil(PairingScreenState.nearbyHelp(found: 0, lookedSeconds: 1))
        XCTAssertNil(PairingScreenState.nearbyHelp(found: 2, lookedSeconds: 30))
        XCTAssertEqual(PairingScreenState.nearbyHelp(found: 0, lookedSeconds: 6),
                       "Nothing found? LAN access may be off: turn it on in MASON Settings > Devices on the Mac.")
    }

    func testAllowIssuesACodeAndOpensTheSheetWithTheChosenRole() {
        let m = model(owner: true)
        var sent: [Mason_V1_Command] = []
        m.sender = { sent.append($0) }
        m.allowPairRequest(id: 7, role: "viewer")
        XCTAssertEqual(sent.last?.raw.path, "/pair/requests/7/allow")
        XCTAssertNil(m.pairSheetRole, "not before the daemon says the allow worked")
        var r = Mason_V1_CommandResult()
        r.id = sent.last?.id ?? ""
        r.ok = true
        m.handle(result: r)
        XCTAssertEqual(m.pairSheetRole, "viewer")
        XCTAssertEqual(sent.last?.raw.path, "/pair/codes")
        XCTAssertEqual(sent.last?.raw.json, "{\"role\":\"viewer\"}")
        m.closePairSheet()
        XCTAssertNil(m.pairSheetRole)
        XCTAssertEqual(PairRequest.allowCommandID(role: "viewer"), "pair-allow:viewer")
        XCTAssertEqual(PairRequest.muteBody(minutes: 60), "{\"minutes\":60}")
        XCTAssertEqual(PairRequest.mutePath, "/pair/requests/mute")
    }
}
