// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import MonitorCore

final class URLSchemeClaimTests: XCTestCase {
    private let own = URL(fileURLWithPath: "/Applications/MASON.app")
    private let stale = URL(fileURLWithPath: "/Users/x/runtimes/monitors/swift-118b6c56/MASON.app")

    func testURLSchemeClaimAnotherHandlerIsClaimed() {
        XCTAssertEqual(URLSchemeClaim.decide(current: stale, own: own, environment: [:]), .claim)
    }

    func testURLSchemeClaimOwnHandlerIsLeft() {
        XCTAssertEqual(URLSchemeClaim.decide(current: own, own: own, environment: [:]), .alreadyHandler)
        // A trailing slash is still this bundle.
        let slash = URL(fileURLWithPath: "/Applications/MASON.app/", isDirectory: true)
        XCTAssertEqual(URLSchemeClaim.decide(current: slash, own: own, environment: [:]), .alreadyHandler)
    }

    func testURLSchemeClaimNoHandlerIsClaimed() {
        XCTAssertEqual(URLSchemeClaim.decide(current: nil, own: own, environment: [:]), .claim)
    }

    func testURLSchemeClaimSkippedUnderXCTestOrOptOut() {
        XCTAssertEqual(URLSchemeClaim.decide(current: stale, own: own, environment: [:], underXCTest: true), .skipped)
        XCTAssertEqual(URLSchemeClaim.decide(current: stale, own: own, environment: ["XCTestConfigurationFilePath": "/x"]), .skipped)
        XCTAssertEqual(URLSchemeClaim.decide(current: nil, own: own, environment: ["MASON_MONITOR_NO_URL_CLAIM": "1"]), .skipped)
        // Only `1` opts out.
        XCTAssertEqual(URLSchemeClaim.decide(current: stale, own: own, environment: ["MASON_MONITOR_NO_URL_CLAIM": "0"]), .claim)
    }

    func testURLSchemeClaimBareExecutableIsNotABundle() {
        let bare = URL(fileURLWithPath: "/w/clients/swift/.build/debug")
        XCTAssertEqual(URLSchemeClaim.decide(current: stale, own: bare, environment: [:]), .notABundle)
    }

    private final class Calls {
        var built = 0, asked = 0, registered: [URL] = [], defaulted: [URL] = []
    }

    private func fake(_ calls: Calls, current: URL?, registerError: String? = nil) -> () -> URLSchemeClaim.Services {
        return {
            calls.built += 1
            return URLSchemeClaim.Services(
                currentHandler: { calls.asked += 1; return current },
                register: { calls.registered.append($0); return registerError },
                setDefault: { calls.defaulted.append($0); return nil }
            )
        }
    }

    func testURLSchemeClaimLaunchClaimsOnce() {
        let calls = Calls()
        let o = URLSchemeClaim.atLaunch(own: own, environment: [:], underXCTest: false, services: fake(calls, current: stale))
        XCTAssertEqual(o, URLSchemeClaim.Outcome(decision: .claim, errors: []))
        XCTAssertEqual(calls.built, 1)
        XCTAssertEqual(calls.asked, 1)
        XCTAssertEqual(calls.registered, [own])
        XCTAssertEqual(calls.defaulted, [own])
        XCTAssertEqual(URLSchemeClaim.logLine(o, own: own), "mason:// now opens /Applications/MASON.app")
    }

    func testURLSchemeClaimLaunchAsHandlerDoesNothing() {
        let calls = Calls()
        let o = URLSchemeClaim.atLaunch(own: own, environment: [:], underXCTest: false, services: fake(calls, current: own))
        XCTAssertEqual(o.decision, .alreadyHandler)
        XCTAssertEqual(calls.asked, 1)
        XCTAssertTrue(calls.registered.isEmpty)
        XCTAssertTrue(calls.defaulted.isEmpty)
        XCTAssertNil(URLSchemeClaim.logLine(o, own: own))
    }

    func testURLSchemeClaimLaunchReportsErrors() {
        let calls = Calls()
        let o = URLSchemeClaim.atLaunch(own: own, environment: [:], underXCTest: false, services: fake(calls, current: nil, registerError: "LSRegisterURL -10811"))
        XCTAssertEqual(o.errors, ["register: LSRegisterURL -10811"])
        XCTAssertEqual(calls.defaulted, [own], "still tries to become the handler")
        XCTAssertEqual(URLSchemeClaim.logLine(o, own: own), "mason:// claim for /Applications/MASON.app failed: register: LSRegisterURL -10811")
    }

    /// With the defaults (this process's environment, XCTest loaded) Launch Services is never
    /// built, so not even the current handler is asked for.
    func testURLSchemeClaimLaunchUnderXCTestNeverTouchesLaunchServices() {
        XCTAssertTrue(URLSchemeClaim.xcTestLoaded)
        let calls = Calls()
        let o = URLSchemeClaim.atLaunch(own: own, services: fake(calls, current: stale))
        XCTAssertEqual(o.decision, .skipped)
        XCTAssertEqual(calls.built, 0)
        XCTAssertEqual(calls.asked, 0)
        XCTAssertTrue(calls.registered.isEmpty)
        XCTAssertTrue(calls.defaulted.isEmpty)
        let opted = Calls()
        _ = URLSchemeClaim.atLaunch(own: own, environment: ["MASON_MONITOR_NO_URL_CLAIM": "1"], underXCTest: false, services: fake(opted, current: stale))
        XCTAssertEqual(opted.built, 0)
    }
}
