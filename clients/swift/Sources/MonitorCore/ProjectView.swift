// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

/// How a project card is coloured (decisions 2889 and 3656). Health `error` or `warn`: that colour,
/// active or not. Otherwise green when active and the plain surface when paused or idle. The grey
/// bottom band follows `active`, not the tone.
public enum ProjectCardTone: Equatable, Sendable {
    case inactive, ok, warn, error

    public static func of(_ c: Mason_V1_ProjectCard) -> ProjectCardTone {
        of(active: c.active, level: c.hasHealth ? c.health.level : "ok")
    }

    public static func of(active: Bool, level: String) -> ProjectCardTone {
        switch level {
        case "error": return .error
        case "warn": return .warn
        default: return active ? .ok : .inactive
        }
    }
}

/// How the CI card inside a project card is coloured (task 3061). Independent of the project card's
/// tone: only `red` turns the card's background red, never `rerunning` or `unknown`. `warn` (only tests of
/// a warning-only group failed) turns it warning yellow.
public enum CiCardTone: Equatable, Sendable {
    case green, running, red, warn, rerunning, unknown, none

    public static func of(state: String) -> CiCardTone {
        switch state {
        case "green": return .green
        case "running": return .running
        case "red": return .red
        case "warn": return .warn
        case "rerunning": return .rerunning
        case "none": return .none
        default: return .unknown
        }
    }

    /// The card's background is red.
    public var redBackground: Bool { self == .red }

    /// The word beside the status dot.
    public var word: String {
        switch self {
        case .green: return "Green"
        case .running: return "Running"
        case .red: return "Red"
        case .warn: return "Warning"
        case .rerunning: return "Rerunning"
        case .unknown: return "Unknown"
        case .none: return "No CI configured"
        }
    }
}

/// The button under the CI card (task 4598): start a CI setup chat, or open the one under way.
public enum CiSetupButton: Equatable, Sendable {
    case setUp, openChat
}

/// The question "Set up CI" asks before it starts a session.
public struct CiSetupAsk: Equatable, Sendable {
    public var project: String
    /// The base branch already has a CI workflow.
    public var hasWorkflow: Bool

    public var text: String {
        let found = hasWorkflow ? "\(project) already has a CI workflow; MASON is not connected to it. " : ""
        return found + "This will start an LLM session to help set up CI for \(project). Continue?"
    }
}

/// What the CI card shows. `link` is the run's address, or nil when the daemon sent none (and for
/// a project with no CI): no link is drawn then.
public struct CiCardContent: Equatable, Sendable {
    public var tone: CiCardTone
    public var word: String
    /// Seven characters of the commit; empty when not known.
    public var sha: String
    /// "5 min ago"; empty when not known.
    public var age: String
    public var line: String
    public var link: URL?
    /// "Full CI: red a1ad6d7 2 h ago, 2 behind", then a line for the nights each full-run schedule
    /// was green; empty when no full run has finished.
    public var fullLine: String
    public var fullTone: CiCardTone
    public var fullLink: URL?
    /// nil: no button. Always nil for a client that cannot act.
    public var button: CiSetupButton?
    /// `CiStatus.has_workflow`, for the confirmation.
    public var hasWorkflow: Bool

    public static let linkTitle = "Open on GitHub"

    public init(_ c: Mason_V1_CiStatus, canAct: Bool = false, now: Date = Date()) {
        tone = CiCardTone.of(state: c.state)
        word = tone.word
        sha = String(c.sha.prefix(7))
        age = c.sinceMs == 0 ? "" : CiCardContent.ago(now.timeIntervalSince1970 - Double(c.sinceMs) / 1000)
        line = c.line
        link = tone == .none || c.url.isEmpty ? nil : URL(string: c.url)
        fullTone = CiCardTone.of(state: c.fullState)
        fullLink = c.fullURL.isEmpty ? nil : URL(string: c.fullURL)
        if !c.fullLine.isEmpty {
            // A warning is never shown by colour alone.
            let says = c.fullLine.lowercased().contains("warn")
            fullLine = c.fullState == "warn" && !says ? "\(c.fullLine) (warning)" : c.fullLine
        } else if c.fullState.isEmpty {
            fullLine = ""
        } else {
            var t = "Full CI: \(c.fullState == "warn" ? "warning" : c.fullState) \(c.fullSha.prefix(7))"
            if c.fullSinceMs != 0 { t += " " + CiCardContent.ago(now.timeIntervalSince1970 - Double(c.fullSinceMs) / 1000) }
            if c.fullBehind > 0 { t += ", \(c.fullBehind) behind" }
            if c.fullRunning { t += ", another running" }
            fullLine = t
        }
        fullLine = ([fullLine] + c.fullNights).filter { !$0.isEmpty }.joined(separator: "\n")
        hasWorkflow = c.hasWorkflow_p
        // A setup state that is not a reading of a run replaces the status row with muted words.
        var words: String?
        switch c.setup {
        case .none:
            button = .setUp
        case .settingUp:
            button = .openChat
            words = "Setting up"
        case .watchOff:
            button = .setUp
            words = c.line
        case .unspecified, .configured, .unavailable, .UNRECOGNIZED:
            button = nil
        }
        if let words {
            tone = .none
            word = words
            (sha, age, link, fullLine, fullLink) = ("", "", nil, "", nil)
        }
        if !canAct { button = nil }
    }

    public static func setUpId(_ project: String) -> String { "project-card:setup-ci:\(project)" }
    public static func openChatId(_ project: String) -> String { "project-card:setup-ci-open:\(project)" }

    /// The open CI setup session of `project`, from the header's active sessions.
    public static func setupSession(_ sessions: [Mason_V1_ActiveSession], project: String) -> UInt64? {
        sessions.first { $0.kind == "ci-setup" && $0.label == "CI setup: \(project)" }?.id
    }

    static func ago(_ seconds: Double) -> String {
        let s = max(0, Int(seconds))
        switch s {
        case 0..<60: return "\(s) s ago"
        case 60..<3600: return "\(s / 60) min ago"
        case 3600..<86400: return "\(s / 3600) h ago"
        default: return "\(s / 86400) d ago"
        }
    }
}

/// One state tile of a project card.
public struct ProjectTile: Equatable, Sendable {
    public var state: String
    public var count: UInt32
    public var label: String
    public var wantsYou: Bool
}

/// What a project card shows, worked out from the daemon's card and the device. A view only draws it.
public struct ProjectCardContent: Equatable, Sendable {
    public var project: String
    public var isSelf: Bool
    /// "MASON" marks the self project, unless it is named mason (then the title says it); nil otherwise.
    public var selfLabel: String?
    public var tone: ProjectCardTone
    /// Not paused, and work or a release build is in flight: the band is grey otherwise.
    public var active: Bool
    /// Only for `warn` and `error`; empty otherwise.
    public var healthLine: String
    public var healthLevel: String
    public var healthOpen: String
    /// Every red problem as its own row, each with what to do about it (task 3293). Empty for an
    /// older daemon and for a card that is not red: the single `healthLine` stands then.
    public var problems: [ProjectProblemRow]
    /// Only states with a count above zero.
    public var tiles: [ProjectTile]
    public var releasesConfigured: Bool
    /// "train version, step" while a release build runs; empty otherwise.
    public var releaseProgress: String
    public var releaseLatest: String
    /// The daemon has not read the project's release state yet: "Loading…", no setup offer.
    public var releasesLoading: Bool
    /// "Set up releases" when releases are known not to be configured.
    public var setUpReleases: Bool
    public var showExpress: Bool
    public var expressLabel: String
    public var showPause: Bool
    public var pauseLabel: String
    public var paused: Bool
    public var ci: CiCardContent
    /// "Main tests green": only beside a flaky line, and only when CI is green (#4842).
    public var mainTests: String?
    /// The daemon's flaky tests line and the tests; nil and empty when there are none. Flaky tests
    /// never change `tone` or `ci`.
    public var flakyLine: String?
    public var flakyTests: [Mason_V1_FlakyTest]
    /// Fixed tests still being confirmed on the base; nil when none is.
    public var confirmingLine: String?

    public init(_ c: Mason_V1_ProjectCard, canAct: Bool, now: Date = Date()) {
        ci = CiCardContent(c.hasCi ? c.ci : Mason_V1_CiStatus.with { $0.state = "none" }, canAct: canAct, now: now)
        let flaky = c.hasDevelopFlaky && !c.developFlaky.line.isEmpty ? c.developFlaky : nil
        flakyLine = flaky?.line
        flakyTests = flaky?.tests ?? []
        // A red full run is a red CI too, whatever the latest run says.
        mainTests = flaky != nil && ci.tone == .green && ci.fullTone != .red ? "Main tests green" : nil
        confirmingLine = c.developConfirming.isEmpty ? nil : c.developConfirming
        project = c.project
        isSelf = c.isSelf
        selfLabel = c.isSelf && c.project.lowercased() != "mason" ? "MASON" : nil
        tone = ProjectCardTone.of(c)
        active = c.active
        let level = c.hasHealth ? c.health.level : "ok"
        healthLevel = level
        let shows = level == "warn" || level == "error"
        healthLine = shows && c.hasHealth ? c.health.line : ""
        healthOpen = shows && c.hasHealth ? c.health.open : ""
        problems = level == "error" && c.hasHealth ? c.health.problems.map { ProjectProblemRow($0, now: now) } : []
        tiles = c.counts.filter { $0.count > 0 }.map {
            ProjectTile(state: $0.state, count: $0.count, label: $0.label.isEmpty ? $0.state : $0.label, wantsYou: $0.wantsYou)
        }
        let r = c.hasRelease ? c.release : Mason_V1_ProjectReleaseCard()
        releasesConfigured = r.configured
        releaseProgress = r.inProgress
            ? [r.train, r.version, r.step].filter { !$0.isEmpty }.joined(separator: " · ") : ""
        releaseLatest = r.latest
        // A card with no release part, or one the daemon marks unknown, is not "unconfigured".
        releasesLoading = !c.hasRelease || !r.known
        setUpReleases = !releasesLoading && !r.configured
        showExpress = canAct
        if c.hasTestingPause && c.testingPause.active {
            expressLabel = TestingPauseText.resumeButtonLabel
        } else {
            expressLabel = "Express"
        }
        showPause = canAct
        paused = c.paused
        pauseLabel = c.paused ? "Resume" : "Pause"
    }

    /// Whether the card draws the single health line: when it has one and no problem rows.
    public var showsHealthLine: Bool { problems.isEmpty && !healthLine.isEmpty }

    /// The one-line confirm before Pause / Resume.
    public var pauseConfirm: String {
        paused ? "Resume work on \(project)?" : "Pause all work on \(project) for 8 hours? Running steps stop at their next boundary."
    }

    public static let buttonHint = "Project view: every project as a card, with its task counts, releases, health and controls"
    public static let buttonIdentifier = "nav:projects"
}

extension MonitorModel {
    /// The cards, self project first, each worked out for this device.
    public var projectCardContents: [ProjectCardContent] {
        (projectCards?.cards ?? []).map { ProjectCardContent($0, canAct: canAct) }
    }

    /// A card's title: filter to the project and go Home.
    public func showProject(_ p: String) {
        project = p
        goFromCard(.home)
    }

    /// A state tile: that state's page, filtered to the project.
    public func openProjectState(_ p: String, state: String) {
        project = p
        goFromCard(Page.sectionPage(state) ?? .home)
    }

    /// "Releases": the Releases page for the project.
    public func openProjectReleases(_ p: String) {
        project = p
        go(.releases)
    }

    /// The health line's link, when it is a `mason://` address.
    public func openHealth(_ address: String) {
        guard let u = URL(string: address), let page = Page.from(url: u) else { return }
        goFromCard(page)
    }

    /// The owner asked for `page` from a card. The phone's tabs follow the model's page, but Home
    /// also is where the model rests (a swipe back), so only an asked-for Home selects its tab.
    private func goFromCard(_ page: Page) {
        go(page)
        if page == .home { phoneTabs.selected = .home }
    }

    /// Pause or resume one project. `PauseWork` for all work, `ResumeWork` for every mode.
    static let pauseSeconds: UInt64 = 8 * 3600

    public func togglePause(project p: String, paused: Bool) {
        var c = Mason_V1_Command()
        if paused {
            c.resume = .with { $0.project = p }
        } else {
            c.pause = .with { $0.project = p; $0.mode = "all"; $0.forSeconds = MonitorModel.pauseSeconds }
        }
        send(c)
    }
}

extension MonitorModel {
    /// The card's "Set up CI" button: ask first.
    public func askCiSetup(project p: String, hasWorkflow: Bool) {
        ciSetupAsk = CiSetupAsk(project: p, hasWorkflow: hasWorkflow)
    }

    /// The answer to the confirmation: Yes starts the setup session, No sends nothing.
    public func confirmCiSetup(_ yes: Bool) {
        guard let ask = ciSetupAsk else { return }
        ciSetupAsk = nil
        guard yes else { return }
        var c = Mason_V1_Command()
        c.ciSetup = .with { $0.action = "start"; $0.project = ask.project }
        send(c)
    }

    /// The card's Open chat button: the project's setup session, when the header lists one.
    @discardableResult
    public func openCiSetupChat(project p: String) -> Bool {
        guard let id = CiCardContent.setupSession(header?.activeSessions ?? [], project: p) else { return false }
        openOwnerSession(id)
        return true
    }

    /// The Express dialog for a project card. The landing view may not hold this project's card
    /// (the project filter is on another project), so the dialog then opens with no Land now rows:
    /// the Testing pause choice still works.
    public func askExpress(card c: Mason_V1_ProjectCard) {
        expressAsk = expressDialog(project: c.project)
            ?? ExpressDialog(project: c.project, rows: [], runningBatch: 0, batchTasks: [],
                             pauseActive: c.hasTestingPause && c.testingPause.active)
    }
}
