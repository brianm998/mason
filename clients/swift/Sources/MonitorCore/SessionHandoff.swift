// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

/// Where an agent session opens: the provider's own app, or MASON's chat. A preference of this
/// monitor, shared by its windows.
public enum SessionTarget: String, CaseIterable, Sendable {
    case nativeApp = "app"
    case mason

    public var title: String { self == .mason ? "MASON" : "Native app" }
}

/// The button that was pressed, so what happened is said beside it.
public enum SessionOrigin: Equatable, Sendable {
    case task(UInt64)
    case banner
    case panel
    case review
    case help(UInt64)
    case diagnosis(String)
    case history
}

/// The one line said after a session was asked for.
public struct HandoffNotice: Equatable, Sendable {
    public var session: UInt64
    public var origin: SessionOrigin
    public var text: String
    /// Set when the app resumed the agent's session, so it was given no prompt: what Copy brief copies.
    public var briefFile: String?
    public var prompt = ""
}

/// What `mason session handoff` ended with.
public struct CLIResult: Equatable, Sendable {
    public var code: Int32
    public var stdout: String
    public var stderr: String

    public init(code: Int32, stdout: String = "", stderr: String = "") {
        self.code = code
        self.stdout = stdout
        self.stderr = stderr
    }
}

/// What the daemon's hand-off answer says to open (and, from the CLI, whether it resumed).
public struct HandoffAnswer: Equatable, Sendable {
    public var provider = ""
    public var folder = ""
    public var session: String?
    public var host = ""
    public var prompt = ""
    public var briefFile = ""
    public var resumed = false

    public init?(json: String) {
        guard let d = json.data(using: .utf8), let o = (try? JSONSerialization.jsonObject(with: d)) as? [String: Any],
              let provider = o["provider"] as? String, let folder = o["folder"] as? String
        else { return nil }
        self.provider = provider
        self.folder = folder
        session = o["session"] as? String
        host = o["host"] as? String ?? ""
        prompt = o["prompt"] as? String ?? ""
        briefFile = o["brief_file"] as? String ?? ""
        resumed = o["resumed"] as? Bool ?? false
    }

    public var app: String { Self.app(provider) }

    static func app(_ provider: String) -> String {
        switch provider {
        case "claude": return "Claude"
        case "codex": return "Codex"
        default: return provider.isEmpty ? "provider's" : provider
        }
    }

    /// The new-session link (the App Store build, which cannot run the CLI).
    public var newSessionLink: URL? {
        var safe = CharacterSet()
        safe.insert(charactersIn: "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-._~")
        func enc(_ s: String) -> String { s.addingPercentEncoding(withAllowedCharacters: safe) ?? "" }
        switch provider {
        case "claude": return URL(string: "claude://code/new?folder=\(enc(folder))&q=\(enc(prompt))")
        case "codex": return URL(string: "codex://threads/new?path=\(enc(folder))&prompt=\(enc(prompt))")
        default: return nil
        }
    }

    /// The provider's command line in the session's folder, for Terminal.
    public var terminalArgv: [String]? {
        let q = OpenSession.shellQuote
        let command: String
        switch (provider, session) {
        case ("claude", let id?): command = "claude --resume \(q(id))"
        case ("codex", let id?): command = "codex resume \(q(id))"
        case ("claude", nil), ("codex", nil): command = "\(provider) \(q(prompt))"
        default: return nil
        }
        return ["/bin/sh", "-c", "cd \(q(folder)) && exec \(command)"]
    }
}

/// One request to open a session.
struct HandoffRequest: Equatable {
    var session: UInt64
    var origin: SessionOrigin
    var seed: String?
    var confirm = false
    /// A review session created without a turn: MASON's chat must start one itself.
    var startReview = false
}

extension MonitorModel {
    /// Kinds whose agent needs MASON's own tools (the daemon refuses to hand them off).
    static let masonOnlyKinds: Set<String> = ["newproject", "newproject_plan", "release-setup", "ci-setup", "steps"]

    static let reviewStartText = "Go ahead with the review above."

    /// Can this build open a provider's app at all? Not the iPhone and iPad, which set no hook.
    public var canHandOff: Bool { flavour == .store ? linkOpener != nil : appLauncher != nil }

    /// Would a session asked for now go to the app?
    var opensInNativeApp: Bool { sessionTarget == .nativeApp && canHandOff && !daemonIsRemote && readOnlyReason == nil }

    /// The one place that decides where an agent session opens. `again` is Open again, which asks
    /// for the app whatever the setting.
    public func openSession(_ id: UInt64, from origin: SessionOrigin, kind: String = "", seed: String? = nil,
                            confirm: Bool = false, startReview: Bool = false, again: Bool = false) {
        let h = HandoffRequest(session: id, origin: origin, seed: seed, confirm: confirm, startReview: startReview)
        handoffNotice = nil
        let wanted = again || sessionTarget == .nativeApp
        guard wanted, canHandOff, readOnlyReason == nil, !Self.masonOnlyKinds.contains(kind) else {
            openInMason(h)
            return
        }
        if daemonIsRemote {
            openInMason(h, why: "The daemon is on another machine, so this is MASON's chat.")
            return
        }
        say(h, "Opening the session…")
        // The CLI always ends, so a second click waits for it; a daemon's answer can be lost.
        if flavour != .store, handingOff.contains(where: { $0.session == id }) { return }
        handingOff.removeAll { $0.session == id }
        handingOff.append(h)
        if flavour == .store {
            raw("POST", "/sessions/\(id)/handoff", json: "{\"confirm\":\(confirm)}", id: "handoff:\(id)")
        } else {
            let argv = [cliPath, "session", "handoff", String(id), "--json"] + (confirm ? ["--confirm"] : [])
            appLauncher?(argv) { [weak self] result in self?.cliEnded(id, result) }
        }
    }

    private func say(_ h: HandoffRequest, _ text: String, brief: String? = nil, prompt: String = "") {
        handoffNotice = HandoffNotice(session: h.session, origin: h.origin, text: text, briefFile: brief, prompt: prompt)
    }

    private func openInMason(_ h: HandoffRequest, why: String? = nil) {
        if h.origin == .review { reviewPopup = nil }
        openOwnerSession(h.session, seed: h.seed)
        if h.startReview { sendOwnerMessage(Self.reviewStartText) }
        if let why { say(h, why) }
    }

    private func opened(_ h: HandoffRequest, _ text: String, brief: String? = nil, prompt: String = "") {
        say(h, text, brief: brief, prompt: prompt)
        if h.origin == .review { reviewPopup?.handedOff = true; reviewPopup?.starting = false }
    }

    private func take(_ id: UInt64) -> HandoffRequest? {
        guard let i = handingOff.firstIndex(where: { $0.session == id }) else { return nil }
        return handingOff.remove(at: i)
    }

    /// The daemon refused beside a running step: ask on the task page, else use the chat.
    private func stepRunning(_ h: HandoffRequest) {
        if case .task(let task) = h.origin, !h.confirm {
            handoffNotice = nil
            chatStepRunning = task
        } else {
            openInMason(h, why: "The task's step is running, so this is MASON's chat.")
        }
    }

    private func cliEnded(_ id: UInt64, _ r: CLIResult) {
        guard let h = take(id) else { return }
        let answer = r.stdout.split(separator: "\n").reversed().lazy.compactMap { HandoffAnswer(json: String($0)) }.first
        let said = r.stderr.split(separator: "\n").last.map(String.init) ?? ""
        switch r.code {
        case 0:
            let app = answer?.app ?? "the app"
            if let answer, answer.resumed {
                opened(h, "Opened in \(app). The session was resumed, so the app was given no prompt.",
                       brief: answer.briefFile, prompt: answer.prompt)
            } else {
                opened(h, "Opened in \(app).")
            }
        // The CLI's exit code for "no app handles the link".
        case 3:
            openInTerminal(h, answer)
        default:
            if r.stderr.contains("needs a confirm") { stepRunning(h) }
            else if r.stderr.contains("on another host") {
                openInMason(h, why: "The daemon is on another machine, so this is MASON's chat.")
            } else {
                openInMason(h, why: "The app could not be opened (\(said.isEmpty ? "mason exited \(r.code)" : said)), so this is MASON's chat.")
            }
        }
    }

    private func openInTerminal(_ h: HandoffRequest, _ answer: HandoffAnswer?) {
        let app = answer?.app ?? "provider's"
        let neither = "The \(app) app and Terminal could not be opened, so this is MASON's chat."
        let failed: @MainActor () -> Void = { [weak self] in self?.openInMason(h, why: neither) }
        if let argv = answer?.terminalArgv, terminalFallback?(argv, failed) == true {
            opened(h, "The \(app) app could not be opened, so this is in Terminal.")
        } else {
            failed()
        }
    }

    /// The App Store build's answers, and the daemon's answers to Done and Continue in MASON.
    func handleHandoff(result r: Mason_V1_CommandResult) {
        let parts = r.id.split(separator: ":")
        guard parts.count == 2, let id = UInt64(parts[1]) else { return }
        switch parts[0] {
        case "handoff":
            guard let h = take(id) else { return }
            if !r.ok {
                if r.json.contains("\"step_running\"") { stepRunning(h) }
                else { openInMason(h, why: "The app could not be opened (\(r.error)), so this is MASON's chat.") }
            } else if let a = HandoffAnswer(json: r.json), a.host != localHostName() {
                openInMason(h, why: "The daemon is on another machine, so this is MASON's chat.")
            } else if let a = HandoffAnswer(json: r.json), let link = a.newSessionLink, linkOpener?(link) == true {
                raw("POST", "/sessions/\(id)/handoff", json: "{\"opened\":true}", id: "handoff-opened:\(id)")
                opened(h, "Opened in \(a.app).")
            } else {
                let app = HandoffAnswer(json: r.json)?.app ?? "provider's"
                openInMason(h, why: "The \(app) app could not be opened, so this is MASON's chat.")
            }
        case "handoff-done", "handoff-continue":
            if !r.ok {
                ownerSessionError = r.error
                handoffNotice = HandoffNotice(session: id, origin: .panel, text: r.error)
            } else if parts[0] == "handoff-continue" {
                handoffNotice = nil
                openOwnerSession(id)
            } else {
                handoffNotice = nil
                if ownerSessionDialog == id { refreshOwnerSession() }
            }
        default:
            break
        }
    }

    /// Open again, for a handed-off session.
    public func openAgain(_ id: UInt64, from origin: SessionOrigin) {
        openSession(id, from: origin, again: true)
    }

    /// Done: end the hand-off.
    public func endHandoff(_ id: UInt64) {
        raw("POST", "/sessions/\(id)/done", json: "{}", id: "handoff-done:\(id)")
    }

    /// End the hand-off, then open MASON's chat.
    public func continueInMason(_ id: UInt64) {
        raw("POST", "/sessions/\(id)/done", json: "{}", id: "handoff-continue:\(id)")
    }

    /// Copy the brief the app was not given: the file's text, or the prompt that names it.
    public func copyBrief() {
        guard let n = handoffNotice, let file = n.briefFile else { return }
        copier?((try? String(contentsOfFile: file, encoding: .utf8)) ?? n.prompt)
    }

    /// Another window changed the setting.
    func reloadSessionTarget() {
        let stored = Self.storedSessionTarget(prefs)
        if sessionTarget != stored { sessionTarget = stored }
    }

    static func storedSessionTarget(_ prefs: Preferences) -> SessionTarget {
        prefs.string(Keys.sessionTarget).flatMap(SessionTarget.init(rawValue:)) ?? .nativeApp
    }

    public static func hostName() -> String {
        var buffer = [CChar](repeating: 0, count: 256)
        guard gethostname(&buffer, 255) == 0 else { return "" }
        return String(decoding: buffer.prefix { $0 != 0 }.map { UInt8(bitPattern: $0) }, as: UTF8.self)
    }
}
