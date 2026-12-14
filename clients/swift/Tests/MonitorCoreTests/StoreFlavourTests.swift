// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import MonitorCore

/// The App Sandbox build's differences, without a window or a sandbox.
@MainActor
final class StoreFlavourTests: XCTestCase {
    func testStoreNeverAllowsInstall() {
        XCTAssertFalse(Flavour.store.installAllowed)
        XCTAssertTrue(Flavour.direct.installAllowed)
    }

    func testOpenSessionActions() {
        XCTAssertEqual(Flavour.store.openSessionAction, .copy)
        XCTAssertEqual(Flavour.direct.openSessionAction, .launch)
    }

    func testStoreCopiesTheLineAndNeverLaunches() {
        let m = MonitorModel()
        m.flavour = .store
        m.cliPath = "/cli/mason"
        var launched = 0
        var copied: [String] = []
        m.launcher = { _ in launched += 1; return true }
        m.copier = { copied.append($0) }
        m.launchSession(7, anyway: false)
        XCTAssertEqual(launched, 0)
        XCTAssertEqual(copied, ["/cli/mason task open 7"])
        XCTAssertEqual(m.sessionNotice, OpenSession.copiedNotice("/cli/mason task open 7"))
    }

    func testDirectStillLaunches() {
        let m = MonitorModel()
        m.cliPath = "/cli/mason"
        var launched: [[String]] = []
        m.launcher = { launched.append($0); return true }
        m.launchSession(7, anyway: false)
        XCTAssertEqual(launched, [["/cli/mason", "task", "open", "7"]])
    }

    func testStoreOffersNoUpdateEvenWithInstallSet() {
        let m = MonitorModel()
        m.flavour = .store
        m.onInstall = { _ in XCTFail("install must not be called") }
        XCTAssertFalse(m.updateAvailable)
    }

    private func fakeDir(port: Int, secret: String) throws -> URL {
        let d = FileManager.default.temporaryDirectory.appendingPathComponent("store-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: d, withIntermediateDirectories: true)
        try #"{"port":\#(port),"pid":42,"started_ms":9}"#.write(to: d.appendingPathComponent("daemon.json"), atomically: true, encoding: .utf8)
        try (secret + "\n").write(to: d.appendingPathComponent("owner.secret"), atomically: true, encoding: .utf8)
        return d
    }

    func testBookmarkResolvedDirectoryGivesPortAndSecret() throws {
        let dir = try fakeDir(port: 4711, secret: "s3cret")
        defer { try? FileManager.default.removeItem(at: dir) }
        final class Log: @unchecked Sendable { var events: [String] = [] }
        let log = Log()
        let d = StoreDiscovery(
            load: { Data("bookmark".utf8) },
            resolve: { _ in dir },
            startAccess: { _ in log.events.append("start"); return true },
            stopAccess: { _ in log.events.append("stop") })
        let info = d.info()
        XCTAssertEqual(info?.port, 4711)
        XCTAssertEqual(info?.secret, "s3cret")
        XCTAssertEqual(log.events, ["start", "stop"])
    }

    func testNoBookmarkOrDeniedAccessGivesNil() throws {
        let dir = try fakeDir(port: 1, secret: "x")
        defer { try? FileManager.default.removeItem(at: dir) }
        let none = StoreDiscovery(load: { nil }, resolve: { _ in dir }, startAccess: { _ in true }, stopAccess: { _ in })
        XCTAssertNil(none.info())
        let denied = StoreDiscovery(load: { Data() }, resolve: { _ in dir }, startAccess: { _ in false }, stopAccess: { _ in })
        XCTAssertNil(denied.info())
        let stale = StoreDiscovery(load: { Data() }, resolve: { _ in nil }, startAccess: { _ in true }, stopAccess: { _ in })
        XCTAssertNil(stale.info())
    }
}
