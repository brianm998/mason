// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol
import XCTest

@testable import MonitorCore

/// Task #2580: every control whose effect the daemon reports goes pending on the frame it is
/// pressed. The clock and the views are driven by hand; nothing waits.
@MainActor
final class PendingControlsTests: XCTestCase {
    private final class Sent { var commands: [Mason_V1_Command] = [] }

    private func fixture() -> (MonitorModel, Sent) {
        let m = MonitorModel()
        m.connected = true
        m.isOwner = true
        let sent = Sent()
        m.sender = { c in
            MainActor.assumeIsolated {
                // The entry exists before the command leaves.
                var isRead = false
                if case .raw? = c.body, c.raw.method == "GET" { isRead = true }
                if !isRead {
                    XCTAssertNotNil(m.pending[c.id], "no pending command before the write of \(c.id)")
                }
                sent.commands.append(c)
            }
        }
        return (m, sent)
    }

    private func usage(_ name: String, availability: String) -> Mason_V1_ServerMessage {
        var p = Mason_V1_ProviderStatus()
        p.name = name
        p.availability = availability
        var u = Mason_V1_UsageView()
        u.providers = [p]
        var v = Mason_V1_View()
        v.body = .usage(u)
        var vu = Mason_V1_ViewUpdate()
        vu.view = v
        var m = Mason_V1_ServerMessage()
        m.view = vu
        return m
    }

    private func result(_ id: String, ok: Bool, error: String = "") -> Mason_V1_ServerMessage {
        var r = Mason_V1_CommandResult()
        r.id = id
        r.ok = ok
        r.error = error
        var m = Mason_V1_ServerMessage()
        m.result = r
        return m
    }

    func testResumeProviderIsPendingUntilTheCardIsUnpaused() throws {
        let (m, sent) = fixture()
        m.apply(usage("x", availability: "paused"))
        m.resumeProvider("x")
        XCTAssertEqual(sent.commands.count, 1)
        XCTAssertEqual(m.pendingLabel(kind: "provider", name: "x"), "Resuming…")
        let id = try XCTUnwrap(sent.commands.first?.id)
        m.apply(result(id, ok: true))
        XCTAssertTrue(m.isPending(kind: "provider", name: "x"), "the card still says paused")
        m.apply(usage("x", availability: "accepting"))
        XCTAssertFalse(m.isPending(kind: "provider", name: "x"))
    }

    func testPauseProviderLabelAndRefusal() throws {
        let (m, sent) = fixture()
        m.pauseProvider("x")
        XCTAssertEqual(m.pendingLabel(kind: "provider", name: "x"), "Pausing…")
        m.apply(result(try XCTUnwrap(sent.commands.first?.id), ok: false, error: "no such account"))
        XCTAssertNil(m.pendingNamed("provider", "x"))
        XCTAssertEqual(m.namedError(kind: "provider", name: "x"), "no such account")
        XCTAssertEqual(PendingCommand.refusalShownAt(kind: "provider"), "next to the control")
    }

    func testResumeProviderTimesOut() {
        let (m, _) = fixture()
        m.resumeProvider("x")
        let start = Date()
        m.expireUnanswered(now: start.addingTimeInterval(PendingCommand.answerTimeout - 1))
        XCTAssertTrue(m.isPending(kind: "provider", name: "x"))
        m.expireUnanswered(now: Date().addingTimeInterval(PendingCommand.answerTimeout + 1))
        XCTAssertFalse(m.isPending(kind: "provider", name: "x"))
        XCTAssertEqual(m.namedError(kind: "provider", name: "x"), PendingCommand.timeoutMessage)
    }

    func testALostConnectionFreesTheControl() {
        let (m, _) = fixture()
        m.pauseProvider("x")
        m.disconnected()
        XCTAssertFalse(m.isPending(kind: "provider", name: "x"))
        XCTAssertNotNil(m.namedError(kind: "provider", name: "x"))
    }

    func testServerStopIsPendingUntilTheLiveViewShowsIt() throws {
        let (m, sent) = fixture()
        func live(_ state: String) {
            var r = Mason_V1_CommandResult()
            r.id = "prov-live"; r.ok = true
            r.json = #"{"providers":[{"name":"q","canControl":true,"serverState":"\#(state)"}]}"#
            m.handleProviders(r)
        }
        live("running")
        m.stopProviderServer("q", now: true)
        XCTAssertEqual(sent.commands.last?.raw.path, "/providers/q/server/stop")
        XCTAssertEqual(sent.commands.last?.raw.json, #"{"now":true}"#)
        XCTAssertEqual(m.pendingLabel(kind: "provider-server", name: "q"), "Stopping…")
        m.apply(result(try XCTUnwrap(sent.commands.last?.id), ok: true))
        XCTAssertEqual(sent.commands.last?.raw.path, "/providers/live", "asks for the live view at once")
        m.apply(usage("q", availability: "waiting"))
        live("running")
        XCTAssertTrue(m.isPending(kind: "provider-server", name: "q"), "the live view still says running")
        live("stopping")
        XCTAssertFalse(m.isPending(kind: "provider-server", name: "q"))

        m.keepProviderServer("q")
        XCTAssertEqual(sent.commands.last?.raw.path, "/providers/q/server/start")
        XCTAssertEqual(m.pendingLabel(kind: "provider-server", name: "q"), "Keeping it running…")
        m.apply(result(try XCTUnwrap(sent.commands.last?.id), ok: false, error: "did not start"))
        XCTAssertFalse(m.isPending(kind: "provider-server", name: "q"))
        XCTAssertEqual(m.namedError(kind: "provider-server", name: "q"), "did not start")
    }

    func testSettingsWithoutAViewEndOnTheAnswer() throws {
        let (m, sent) = fixture()
        m.setProviderPolicy("speed")
        XCTAssertEqual(m.pendingLabel(kind: "setting", name: "policy"), "Saving…")
        m.apply(result(try XCTUnwrap(sent.commands.first?.id), ok: true))
        XCTAssertFalse(m.isPending(kind: "setting", name: "policy"))
    }

    func testEveryProviderCommandHasItsOwnVerb() {
        XCTAssertEqual(PendingCommand.namedVerbs("order_providers").now, "Saving order…")
        XCTAssertEqual(PendingCommand.namedVerbs("add_provider").now, "Adding…")
        XCTAssertEqual(PendingCommand.namedVerbs("remove_provider").now, "Removing…")
        XCTAssertEqual(PendingCommand.namedVerbs("something_new").now, "Working on it…")
    }

    /// Each command-sending method on the model, called against a fake connection: a pending
    /// command exists before the write (the sender asserts it).
    func testCommandMethodsRecordAPendingCommand() {
        let calls: [(String, (MonitorModel) -> Void)] = [
            ("pauseProvider", { $0.pauseProvider("a") }),
            ("resumeProvider", { $0.resumeProvider("a") }),
            ("orderProviders", { $0.orderProviders(["a", "b"]) }),
            ("setProviderPolicy", { $0.setProviderPolicy("speed") }),
            ("setProviderRouting", { $0.setProviderRouting("balanced") }),
            ("moveToAnotherProvider", { $0.moveToAnotherProvider(task: 5) }),
            ("setNodeAccept", { $0.setNodeAccept(true) }),
            ("setNodesUse", { $0.setNodesUse(true) }),
            ("runSchedule", { $0.runSchedule("nightly") }),
            ("revokeDevice", { $0.revokeDevice(3) }),
            ("addTask", { $0.addTask(project: "p", title: "t", body: "b") }),
            ("setProtectedApproval", { $0.setProtectedApproval(5, on: true) }),
            ("editorOp", { $0.editorOp(["op": "x"]) }),
            ("updateDaemon", { $0.updateDaemon() }),
        ]
        for (name, call) in calls {
            let (m, sent) = fixture()
            call(m)
            XCTAssertEqual(sent.commands.count, 1, "\(name) sent nothing")
            XCTAssertEqual(m.pending.count, 1, "\(name) recorded no pending command")
            XCTAssertNotNil(m.pending.values.first?.named ?? m.pending.values.first.map { String($0.task) }, name)
        }
    }

    /// A source scan the test owns: every POST/PUT/DELETE path written in MonitorCore maps to a
    /// named target, so a new daemon command without a pending state fails here.
    func testEveryRawWriteInTheSourcesIsTracked() throws {
        let dir = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()
            .deletingLastPathComponent().appendingPathComponent("Sources/MonitorCore")
        let files = try FileManager.default.contentsOfDirectory(atPath: dir.path).filter { $0.hasSuffix(".swift") }
        XCTAssertFalse(files.isEmpty)
        let patterns = [
            #"raw\("(POST|PUT|DELETE)",\s*"([^"]*)""#,
            #"\$0\.method = "(POST|PUT|DELETE)"; \$0\.path = (?:now \? "[^"]*" : )?"([^"]*)""#,
        ]
        var found = 0
        for f in files {
            let text = try String(contentsOf: dir.appendingPathComponent(f), encoding: .utf8)
            for pat in patterns {
                let re = try NSRegularExpression(pattern: pat)
                for mt in re.matches(in: text, range: NSRange(text.startIndex..., in: text)) {
                    let method = String(text[Range(mt.range(at: 1), in: text)!])
                    var path = String(text[Range(mt.range(at: 2), in: text)!])
                    while let r = path.range(of: #"\\\([^)]*\)"#, options: .regularExpression) { path.replaceSubrange(r, with: "x") }
                    if path == "/announce/claim" || path == "/sessions/x/messages" { continue }
                    found += 1
                    XCTAssertNotNil(PendingCommand.describeRaw(method: method, path: path), "\(f): \(method) \(path) is not tracked")
                }
            }
        }
        XCTAssertGreaterThan(found, 20, "the scan found too few write call sites; did the code move?")
    }
}
