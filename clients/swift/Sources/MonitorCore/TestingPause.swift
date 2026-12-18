// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

/// The testing pause dialog (#2815): what the owner chose so far, and what the daemon says each
/// choice covers (`TESTING_PAUSE_OPTIONS`). The view only draws what this decides.
public struct TestingPauseDialog: Equatable, Sendable {
    public var project: String
    /// "landing" or "all".
    public var scope = "landing"
    /// "waiting", "waiting_and_testing" or "until_empty".
    public var setKind = "waiting"
    public var batchSize = TestingPauseDialog.defaultBatch
    public var hours = TestingPauseDialog.defaultHours
    /// The daemon's answer for this project; nil until it arrives.
    public var options: Mason_V1_TestingPauseOptionsView?

    public static let defaultBatch = 32
    public static let defaultHours = 24
    public static let batchChoices = [8, 16, 32, 64, 128]
    public static let hourChoices = [1, 2, 4, 8, 12, 24]
    public static let scopes: [(key: String, label: String)] = [
        ("landing", "Landing only"), ("all", "All testing"),
    ]
    public static let sets: [(key: String, label: String)] = [
        ("waiting", "Everything waiting to land now"),
        ("waiting_and_testing", "Waiting and in testing"),
        ("until_empty", "Until the queue is empty"),
    ]
    /// The last option is not a choice: a full test always follows, so it is shown as required.
    public static let fullTestLabel = "Run a full test afterwards and file tickets for its reds"

    public init(project: String) { self.project = project }

    public var title: String { "Pause testing for \(project) while its queue lands?" }

    public var cost: String {
        "Changes land with only lint and build checks until a full test runs."
    }

    /// The scope in a sentence.
    public func scopeNote(_ key: String) -> String {
        key == "all" ? "Tasks skip their own tests as well as landing's." : "Tasks still run their own tests; only landing is cut to lint and build."
    }

    /// The hours the daemon allows, at most; the default is kept when the daemon names no limit.
    public var hourChoices: [Int] {
        let max = Int(options?.maxHours ?? 0)
        guard max > 0 else { return Self.hourChoices }
        return Self.hourChoices.filter { $0 <= max }
    }

    public func option(_ kind: String) -> Mason_V1_TestingPauseOption? {
        options?.options.first { $0.setKind == kind }
    }

    public func count(_ kind: String) -> Int { Int(option(kind)?.taskCount ?? 0) }

    public func important(_ kind: String) -> [Mason_V1_ImportantTask] { option(kind)?.important ?? [] }

    /// "31 tasks, 2 important", or "loading…" before the daemon has answered.
    public func summary(_ kind: String) -> String {
        guard option(kind) != nil else { return "loading…" }
        let n = count(kind), i = important(kind).count
        var s = "\(n) task\(n == 1 ? "" : "s")"
        if i > 0 { s += ", \(i) important" }
        return s
    }

    /// "#12 Title (urgent)" for each important task of a set.
    public func importantLines(_ kind: String) -> [String] {
        important(kind).map { "\($0.key) \($0.title) (\($0.why))" }
    }

    /// A typical batch time for what the pause would do, or nil when none was measured.
    public var estimate: String? {
        guard let o = options, o.fastTrackMeasured > 0, o.fastTrackBatchMs > 0 else { return nil }
        return "Fast-track batches lately took about \(LandingCardText.duration(o.fastTrackBatchMs))"
            + (o.medianBatchMs > 0 ? " (normal batches: \(LandingCardText.duration(o.medianBatchMs)))" : "")
    }

    /// Why Confirm is off, or nil when it can be pressed: a pause on nothing does nothing.
    public var blocker: String? {
        if options == nil { return "Loading what the pause would cover…" }
        if options?.active == true { return "A testing pause is already on" }
        if count(setKind) == 0 { return "Nothing is in that set" }
        return nil
    }

    /// The body of `POST /projects/{name}/testing-pause`.
    public var requestBody: [String: Any] {
        ["scope": scope, "set": setKind, "hours": hours, "batch_size": batchSize, "reason": "started from the monitor"]
    }

    public var requestJSON: String {
        let d = try? JSONSerialization.data(withJSONObject: requestBody, options: [.sortedKeys])
        return d.flatMap { String(data: $0, encoding: .utf8) } ?? "{}"
    }
}

/// The words of the banner while a pause is on.
public enum TestingPauseText {
    /// "Testing paused: 31 of 84 landed, lint and build only, since 09:00, ends by 09:00 tomorrow".
    public static func banner(_ s: Mason_V1_TestingPauseState, now: Date = Date(), calendar: Calendar = .current) -> String {
        let start = Date(timeIntervalSince1970: Double(s.startedAt) / 1000)
        let end = Date(timeIntervalSince1970: Double(s.expiresAt) / 1000)
        let what = s.scope == "all" ? "no tests" : "lint and build only"
        return "Testing paused: \(s.landed) of \(s.setSize) landed, \(what), since \(when(start, now: now, calendar: calendar)), ends by \(when(end, now: now, calendar: calendar))"
    }

    /// "09:00", "09:00 tomorrow" or "09:00 yesterday"; a farther day names its date.
    public static func when(_ t: Date, now: Date, calendar: Calendar) -> String {
        let f = DateFormatter()
        f.calendar = calendar
        f.timeZone = calendar.timeZone
        f.locale = Locale(identifier: "en_US_POSIX")
        f.dateFormat = "HH:mm"
        let clock = f.string(from: t)
        let days = calendar.dateComponents([.day], from: calendar.startOfDay(for: now), to: calendar.startOfDay(for: t)).day ?? 0
        switch days {
        case 0: return clock
        case 1: return "\(clock) tomorrow"
        case -1: return "\(clock) yesterday"
        default:
            f.dateFormat = "d MMM HH:mm"
            return f.string(from: t)
        }
    }

    /// The yellow label on a paused project's landing card.
    public static let pausedLabel = "Testing paused"
    /// The card's button while a pause is on.
    public static let resumeButtonLabel = "Resume testing"

    public static let endConfirm = "End the testing pause? Tasks not yet landed are tested normally again, and the full test starts."
}

/// The confirmation dialog of Resume testing: what the pause did so far and what ending it does.
public struct ResumeTestingDialog: Equatable, Sendable {
    public var project: String
    public var landed: UInt32
    public var setSize: UInt32
    public var scope: String

    public init(project: String, landed: UInt32, setSize: UInt32, scope: String) {
        self.project = project; self.landed = landed; self.setSize = setSize; self.scope = scope
    }

    public var title: String { "Resume testing: \(project)" }

    /// "31 of 84 tasks landed without their tests" (lint and build ran when the scope is landing).
    public var progress: String {
        let what = scope == "all" ? "without their tests" : "with lint and build only"
        return "\(landed) of \(setSize) tasks landed \(what)"
    }

    /// What resuming does, one sentence each.
    public var consequences: [String] {
        [
            "Tasks that have not landed are tested normally again.",
            "Tasks that already landed keep their owed test debts.",
            "A full test of the project starts now; if it is red, the failures are filed as tickets.",
            "Until that test is green, the landed tasks count as untested.",
        ]
    }

    public static let confirmLabel = "Resume testing"
    public static let cancelLabel = "Keep paused"
}

extension MonitorModel {
    /// The project's card on the landing view.
    public func landingCard(_ project: String) -> Mason_V1_ProjectLanding? {
        landing?.cards.first { $0.project == project }
    }

    /// The pause shown on a card while it is on; nil otherwise.
    public func activeTestingPause(_ c: Mason_V1_ProjectLanding) -> Mason_V1_TestingPauseState? {
        c.hasTestingPause && c.testingPause.active ? c.testingPause : nil
    }

    /// The cards whose projects are paused, for the banner on Home and the Landing page.
    public var testingPauseBanners: [(project: String, text: String, canEnd: Bool)] {
        (landing?.cards ?? []).compactMap { c in
            guard let s = activeTestingPause(c) else { return nil }
            return (c.project, TestingPauseText.banner(s), canAct)
        }
    }

    /// Owner devices only. On a card the button shows where the daemon offers it; `always` is the
    /// Landing page's menu, which owners can reach whenever no pause is on.
    public func canTestingPause(_ c: Mason_V1_ProjectLanding, always: Bool = false) -> Bool {
        guard canAct, activeTestingPause(c) == nil else { return false }
        return always || c.offerTestingPause
    }

    public func askTestingPause(project: String) {
        testingPauseAsk = TestingPauseDialog(project: project)
        testingPauseOptions = nil
        subscribe?()
    }

    public func cancelTestingPause() {
        testingPauseAsk = nil
        testingPauseOptions = nil
        subscribe?()
    }

    /// The daemon's answer for the dialog now open.
    func noteTestingPauseOptions(_ v: Mason_V1_TestingPauseOptionsView) {
        guard testingPauseAsk?.project == v.project else { return }
        testingPauseOptions = v
        testingPauseAsk?.options = v
    }

    /// Confirm: start the pause. Owner only; the daemon enforces it too.
    public func confirmTestingPause() {
        guard let a = testingPauseAsk, a.blocker == nil else { return }
        var c = Mason_V1_Command()
        c.id = "testing-pause:\(a.project)"
        c.raw = .with { $0.method = "POST"; $0.path = "/projects/\(a.project)/testing-pause"; $0.json = a.requestJSON }
        cancelTestingPause()
        send(c)
        landNotice = "Testing pause requested for \(a.project)"
    }

    /// Resume testing: open its own confirmation dialog (not the Express one).
    public func askResumeTesting(project: String) {
        guard let c = landingCard(project), let s = activeTestingPause(c) else { return }
        resumeTestingAsk = ResumeTestingDialog(project: project, landed: s.landed, setSize: s.setSize, scope: s.scope)
    }

    public func cancelResumeTesting() { resumeTestingAsk = nil }

    /// Confirm: end the pause (one DELETE) and close the dialog.
    public func confirmResumeTesting() {
        guard let a = resumeTestingAsk else { return }
        resumeTestingAsk = nil
        askEndTestingPause(project: a.project)
        confirmEndTestingPause()
    }

    public func askEndTestingPause(project: String) { endTestingPauseAsk = project }
    public func cancelEndTestingPause() { endTestingPauseAsk = nil }

    public func confirmEndTestingPause() {
        guard let p = endTestingPauseAsk else { return }
        endTestingPauseAsk = nil
        var c = Mason_V1_Command()
        c.id = "testing-pause-end:\(p)"
        c.raw = .with { $0.method = "DELETE"; $0.path = "/projects/\(p)/testing-pause"; $0.json = "{}" }
        send(c)
        landNotice = "Ending the testing pause for \(p)"
    }
}
