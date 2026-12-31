// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest

@testable import MonitorCore

/// Open session, without a window: a stub launcher stands in for Terminal.
@MainActor
final class OpenSessionTests: XCTestCase {
    private func model(launchWorks: Bool, launched: Box, copied: Box) -> MonitorModel {
        let m = MonitorModel()
        m.cliPath = "/cli/mason"
        m.launcher = { argv in launched.lines.append(argv.joined(separator: " ")); return launchWorks }
        m.copier = { copied.lines.append($0) }
        return m
    }

    final class Box { var lines: [String] = [] }

    private func result(ok: Bool = true, json: String = "", error: String = "") -> Mason_V1_CommandResult {
        var r = Mason_V1_CommandResult()
        r.id = "session:42"; r.ok = ok; r.json = json; r.error = error
        return r
    }

    func testIdleLaunchesMasonTaskOpen() {
        let l = Box(), c = Box()
        let m = model(launchWorks: true, launched: l, copied: c)
        m.handle(result: result(json: #"{"idle":true,"worktree":"/w","provider":"codex"}"#))
        XCTAssertEqual(l.lines, ["/cli/mason task open 42"])
        XCTAssertTrue(c.lines.isEmpty)
        XCTAssertNil(m.sessionNotice)
    }

    func testAFailingLauncherCopiesAndSaysSo() {
        let l = Box(), c = Box()
        let m = model(launchWorks: false, launched: l, copied: c)
        m.handle(result: result(json: #"{"idle":true}"#))
        XCTAssertEqual(c.lines, ["/cli/mason task open 42"])
        XCTAssertTrue(m.sessionNotice?.contains("Copied") == true)
    }

    func testADaemonRefusalShowsItsText() {
        let m = model(launchWorks: true, launched: Box(), copied: Box())
        m.handle(result: result(ok: false, error: "no such task"))
        XCTAssertEqual(m.sessionNotice, "no such task")
    }

    // MARK: where an agent session opens

    /// A model on a Mac: stub CLI, Terminal and pasteboard, and what it sends. Nothing is opened.
    @MainActor
    private final class Mac {
        let model: MonitorModel
        var cli: [[String]] = []
        var terminal: [[String]] = []
        var sent: [Mason_V1_Command] = []
        var links: [URL] = []
        var copied: [String] = []
        var answer = CLIResult(code: 0)
        var terminalWorks = true
        var paths: [String] { sent.map { "\($0.raw.method) \($0.raw.path)" } }

        init(preferences: Preferences = MemoryPreferences()) {
            model = MonitorModel(preferences: preferences)
            model.cliPath = "/cli/mason"
            model.sender = { [unowned self] in self.sent.append($0) }
            model.copier = { [unowned self] in self.copied.append($0) }
            model.appLauncher = { [unowned self] argv, done in self.cli.append(argv); done(self.answer) }
            model.terminalFallback = { [unowned self] argv, _ in self.terminal.append(argv); return self.terminalWorks }
        }

        func reply(_ id: String, ok: Bool = true, json: String = "", error: String = "") {
            var r = Mason_V1_CommandResult()
            r.id = id; r.ok = ok; r.json = json; r.error = error
            model.handle(result: r)
        }
    }

    private func report(_ provider: String = "claude", session: String? = nil, code: Int32 = 0, resumed: Bool = false) -> CLIResult {
        var o: [String: Any] = ["provider": provider, "folder": "/w/a b", "host": "here",
                                "prompt": "Read the brief", "brief_file": "/nowhere/brief.md", "resumed": resumed]
        if let session { o["session"] = session }
        let d = try! JSONSerialization.data(withJSONObject: o)
        return CLIResult(code: code, stdout: String(decoding: d, as: UTF8.self) + "\n")
    }

    private let opened = #"{"session":{"id":7,"kind":"task","created":true,"draft":"a draft"}}"#

    func testTheDefaultIsTheNativeAppAndTheSettingSurvivesARestartAndReachesEveryWindow() {
        let prefs = MemoryPreferences()
        let first = MonitorModel(preferences: prefs)
        XCTAssertEqual(first.sessionTarget, .nativeApp)
        first.sessionTarget = .mason
        XCTAssertEqual(MonitorModel(preferences: prefs).sessionTarget, .mason)

        let registry = WindowRegistry(shared: MemoryPreferences())
        let a = registry.open(), b = registry.open()
        a.model.sessionTarget = .mason
        XCTAssertEqual(b.model.sessionTarget, .mason)
        b.model.sessionTarget = .nativeApp
        XCTAssertEqual(a.model.sessionTarget, .nativeApp)
    }

    /// Each way in, as the daemon's answer (or the button) reaches the model.
    private var waysIn: [(String, @MainActor (Mac) -> Void)] {
        let o = opened
        return [
            ("task chat", { $0.reply("osession-open:42", json: o) }),
            ("health banner", { $0.model.openSession(7, from: .banner, kind: "health") }),
            ("panel", { $0.model.openSession(7, from: .panel, kind: "task") }),
            ("review open", { $0.model.reviewPopup = ReviewPopup(); $0.model.reviewPopup?.openSession = 7; $0.model.openReviewChat() }),
            ("get help", { $0.reply("oa-help:42", json: o) }),
            ("talk to it", { $0.reply("diagchat:3", json: o) }),
            ("history", { $0.reply("osession-reopen:7", json: o) }),
        ]
    }

    func testEachWayInUsesTheAppAndWithMasonTheChat() {
        for (name, press) in waysIn {
            let app = Mac()
            app.answer = report()
            press(app)
            XCTAssertEqual(app.cli, [["/cli/mason", "session", "handoff", "7", "--json"]], name)
            XCTAssertNil(app.model.ownerSessionDialog, name)
            XCTAssertEqual(app.model.handoffNotice?.text, "Opened in Claude.", name)
            XCTAssertNil(app.model.handoffNotice?.briefFile, name)

            let chat = Mac()
            chat.model.sessionTarget = .mason
            press(chat)
            XCTAssertTrue(chat.cli.isEmpty, name)
            XCTAssertEqual(chat.model.ownerSessionDialog, 7, name)
        }
    }

    func testTheKindsThatNeedMasonNeverUseTheApp() {
        for kind in ["newproject", "newproject_plan", "release-setup", "ci-setup", "steps"] {
            let m = Mac()
            m.model.openSession(7, from: .panel, kind: kind)
            XCTAssertTrue(m.cli.isEmpty, kind)
            XCTAssertEqual(m.model.ownerSessionDialog, 7, kind)
        }
        // The Instructions dialog's steps chat and Make fixes' Open a session, as answered.
        let m = Mac()
        m.reply("steps-session:42", json: opened)
        m.reply("problem-answer:x", json: #"{"session":9}"#)
        XCTAssertTrue(m.cli.isEmpty)
        XCTAssertEqual(m.model.ownerSessionDialog, 9)
    }

    func testAResumedSessionOffersCopyBrief() {
        let m = Mac()
        m.answer = report(session: "abc", resumed: true)
        m.model.openSession(7, from: .panel)
        XCTAssertEqual(m.model.handoffNotice?.briefFile, "/nowhere/brief.md")
        m.model.copyBrief()
        XCTAssertEqual(m.copied, ["Read the brief"], "an unreadable file copies the prompt that names it")
    }

    func testAMissingAppGoesToTheTerminalAndThenToTheChatSayingSo() {
        let m = Mac()
        m.answer = report(session: "abc", code: 3)
        m.model.openSession(7, from: .panel)
        XCTAssertEqual(m.terminal, [["/bin/sh", "-c", "cd '/w/a b' && exec claude --resume abc"]])
        XCTAssertNil(m.model.ownerSessionDialog)
        XCTAssertEqual(m.model.handoffNotice?.text, "The Claude app could not be opened, so this is in Terminal.")

        m.terminalWorks = false
        m.model.openSession(7, from: .panel)
        XCTAssertEqual(m.model.ownerSessionDialog, 7)
        XCTAssertEqual(m.model.handoffNotice?.text, "The Claude app and Terminal could not be opened, so this is MASON's chat.")
    }

    func testAnotherMachineAndAFailureGoToTheChatSayingSo() {
        let remote = Mac()
        remote.model.daemonIsRemote = true
        remote.model.openSession(7, from: .panel)
        XCTAssertTrue(remote.cli.isEmpty)
        XCTAssertEqual(remote.model.ownerSessionDialog, 7)
        XCTAssertTrue(remote.model.handoffNotice?.text.contains("another machine") == true)

        for (stderr, says) in [("This folder is on another host. Run the handoff on x.", "another machine"), ("boom", "boom")] {
            let m = Mac()
            m.answer = CLIResult(code: 1, stderr: stderr)
            m.model.openSession(7, from: .panel)
            XCTAssertEqual(m.model.ownerSessionDialog, 7)
            XCTAssertTrue(m.model.handoffNotice?.text.contains(says) == true, stderr)
        }
    }

    func testBesideARunningStepTheTaskPageAsksAndThenConfirms() {
        let m = Mac()
        m.answer = CLIResult(code: 1, stderr: "the task's step is running; opening a session beside it needs a confirm")
        m.reply("osession-open:42", json: opened)
        XCTAssertEqual(m.model.chatStepRunning, 42)
        XCTAssertNil(m.model.ownerSessionDialog)
        m.answer = report()
        m.model.openTaskChat(42, confirm: true)
        m.reply("osession-open:42", json: opened)
        XCTAssertEqual(m.cli.last, ["/cli/mason", "session", "handoff", "7", "--json", "--confirm"])
    }

    func testTheReviewPopupStartsNoTurnAndHandsOff() {
        let m = Mac()
        m.answer = report()
        m.model.reviewPopup = ReviewPopup()
        m.model.reviewPopup?.prompt = "Review"
        m.model.startReview()
        XCTAssertEqual(m.sent.last?.raw.json, #"{"prompt":"Review","start":false}"#)
        m.reply("review-start", json: #"{"session":{"id":7,"kind":"review","created":true}}"#)
        XCTAssertEqual(m.cli.map { $0[3] }, ["7"])
        XCTAssertEqual(m.model.reviewPopup?.handedOff, true)
        XCTAssertFalse(m.paths.contains("POST /sessions/7/messages"))

        // With no app and no Terminal the chat opens and the turn starts there.
        let none = Mac()
        none.answer = report(code: 3)
        none.terminalWorks = false
        none.model.reviewPopup = ReviewPopup()
        none.model.reviewPopup?.prompt = "Review"
        none.model.startReview()
        none.reply("review-start", json: #"{"session":{"id":7,"kind":"review","created":true}}"#)
        XCTAssertNil(none.model.reviewPopup)
        XCTAssertEqual(none.model.ownerSessionDialog, 7)
        XCTAssertTrue(none.paths.contains("POST /sessions/7/messages"))
    }

    func testTheAppStoreBuildOpensTheNewSessionLinkItself() {
        let m = Mac()
        m.model.flavour = .store
        m.model.appLauncher = nil
        m.model.linkOpener = { [unowned m] in m.links.append($0); return true }
        m.model.localHostName = { "here" }
        m.model.openSession(7, from: .panel)
        XCTAssertEqual(m.paths, ["POST /sessions/7/handoff"])
        m.reply("handoff:7", json: report(session: "abc").stdout)
        XCTAssertEqual(m.links.map(\.absoluteString), ["claude://code/new?folder=%2Fw%2Fa%20b&q=Read%20the%20brief"])
        XCTAssertEqual(m.sent.last?.raw.json, #"{"opened":true}"#)
        XCTAssertEqual(m.model.handoffNotice?.text, "Opened in Claude.")
    }
}
