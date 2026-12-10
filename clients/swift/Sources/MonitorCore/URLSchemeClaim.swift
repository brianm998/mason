// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
#if canImport(AppKit)
import AppKit
import CoreServices
#endif

/// The running MASON.app makes itself the `mason://` handler at launch (decision 2008).
///
/// Every bundle that `scripts/bundle-monitor.sh` builds declares the `mason` scheme, and Launch
/// Services registers each copy it sees: an old hand build, earlier daemon-built monitors, test
/// bundles. Without a claim, `open mason://…` starts whichever one Launch Services prefers, which
/// can be a stale monitor without the page the link names. The decision is pure (`decide`); the
/// Launch Services calls sit behind `Services`, which the tests replace.
public enum URLSchemeClaim {
    public static let scheme = "mason"
    /// Set to `1` to skip the claim (test harnesses that launch a built bundle).
    public static let optOutVariable = "MASON_MONITOR_NO_URL_CLAIM"
    /// Xcode's XCTest runner sets this in the test host's environment.
    public static let xcTestVariable = "XCTestConfigurationFilePath"

    public enum Decision: Equatable, Sendable {
        /// Register this bundle and make it the scheme's default handler.
        case claim
        /// This bundle already handles the scheme: a normal launch does nothing.
        case alreadyHandler
        /// Not running from an `.app` bundle (a bare SwiftPM executable): nothing to register.
        case notABundle
        /// Under XCTest or with the opt-out set: never touch Launch Services.
        case skipped
    }

    /// Whether to claim the scheme, from the current handler (nil when there is none), this
    /// process's bundle URL, its environment and whether XCTest is loaded.
    public static func decide(current: URL?, own: URL, environment: [String: String], underXCTest: Bool = false) -> Decision {
        if underXCTest || environment[xcTestVariable] != nil || environment[optOutVariable] == "1" { return .skipped }
        guard own.pathExtension == "app" else { return .notABundle }
        guard let current else { return .claim }
        return same(current, own) ? .alreadyHandler : .claim
    }

    /// Two bundle URLs name the same bundle: compared as resolved, standardized paths, so a
    /// trailing slash or a symlinked parent (`/tmp` and `/private/tmp`) does not count as another.
    static func same(_ a: URL, _ b: URL) -> Bool {
        func key(_ u: URL) -> String {
            var p = u.standardizedFileURL.resolvingSymlinksInPath().path
            while p.count > 1 && p.hasSuffix("/") { p.removeLast() }
            return p
        }
        return key(a) == key(b)
    }

    /// True when the XCTest framework is loaded into this process (`swift test` does not always
    /// set `XCTestConfigurationFilePath`).
    public static var xcTestLoaded: Bool { NSClassFromString("XCTestCase") != nil }

    /// The Launch Services calls. `register` adds the bundle to the database (`LSRegisterURL`),
    /// `setDefault` makes it the scheme's handler; each returns an error text or nil.
    public struct Services {
        public var currentHandler: () -> URL?
        public var register: (URL) -> String?
        public var setDefault: (URL) -> String?

        public init(currentHandler: @escaping () -> URL?, register: @escaping (URL) -> String?, setDefault: @escaping (URL) -> String?) {
            self.currentHandler = currentHandler
            self.register = register
            self.setDefault = setDefault
        }
    }

    /// What `atLaunch` did, for the log line.
    public struct Outcome: Equatable, Sendable {
        public var decision: Decision
        /// The errors from `register` and `setDefault`, empty when both worked or neither ran.
        public var errors: [String]
    }

    /// The launch path: decide, and on `.claim` register this bundle and make it the handler.
    /// `services` is evaluated only after the XCTest and opt-out checks, so under XCTest Launch
    /// Services is never asked anything, not even for the current handler.
    @discardableResult
    public static func atLaunch(
        own: URL,
        environment: [String: String] = ProcessInfo.processInfo.environment,
        underXCTest: Bool = URLSchemeClaim.xcTestLoaded,
        services: () -> Services
    ) -> Outcome {
        // The same check as `decide` with no handler, so skipped launches never build `services`.
        let early = decide(current: nil, own: own, environment: environment, underXCTest: underXCTest)
        guard early == .claim else { return Outcome(decision: early, errors: []) }
        let ls = services()
        let decision = decide(current: ls.currentHandler(), own: own, environment: environment, underXCTest: underXCTest)
        guard decision == .claim else { return Outcome(decision: decision, errors: []) }
        var errors: [String] = []
        if let e = ls.register(own) { errors.append("register: \(e)") }
        if let e = ls.setDefault(own) { errors.append("set default: \(e)") }
        return Outcome(decision: decision, errors: errors)
    }

    /// The one-line log entry for an outcome, or nil when there is nothing worth saying.
    public static func logLine(_ o: Outcome, own: URL) -> String? {
        switch o.decision {
        case .claim:
            return o.errors.isEmpty
                ? "mason:// now opens \(own.path)"
                : "mason:// claim for \(own.path) failed: \(o.errors.joined(separator: "; "))"
        case .alreadyHandler, .notABundle, .skipped:
            return nil
        }
    }

    #if canImport(AppKit)
    /// The real Launch Services. `setDefault` uses `NSWorkspace.setDefaultApplication(at:…)`, which
    /// names this bundle by its URL (every MASON.app shares the bundle id `org.mason.monitor`, so
    /// the bundle-id API cannot tell them apart); only if that fails does it fall back to
    /// `LSSetDefaultHandlerForURLScheme` with the bundle id.
    public static func system(bundleID: String?) -> Services {
        Services(
            currentHandler: {
                guard let probe = URL(string: "\(scheme)://") else { return nil }
                return NSWorkspace.shared.urlForApplication(toOpen: probe)
            },
            register: { url in
                let status = LSRegisterURL(url as CFURL, true)
                return status == noErr ? nil : "LSRegisterURL \(status)"
            },
            setDefault: { url in
                let done = DispatchSemaphore(value: 0)
                let box = ErrorBox()
                NSWorkspace.shared.setDefaultApplication(at: url, toOpenURLsWithScheme: scheme) { error in
                    box.text = error.map { "\($0.localizedDescription)" }
                    done.signal()
                }
                // Never on the main thread (the caller runs this off it); bounded so a hung
                // Launch Services cannot hold the caller's queue for ever.
                if done.wait(timeout: .now() + 30) == .timedOut { box.text = "no answer from Launch Services" }
                guard let failed = box.text else { return nil }
                guard let id = bundleID else { return failed }
                let status = LSSetDefaultHandlerForURLScheme(scheme as CFString, id as CFString)
                return status == noErr ? nil : "\(failed); LSSetDefaultHandlerForURLScheme \(status)"
            }
        )
    }

    private final class ErrorBox: @unchecked Sendable {
        var text: String?
    }
    #endif
}
