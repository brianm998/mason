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
    /// "Full CI: red a1ad6d7 2 h ago, 2 behind"; empty when no full run has finished.
    public var fullLine: String
    public var fullTone: CiCardTone
    public var fullLink: URL?

    public static let linkTitle = "Open on GitHub"

    public init(_ c: Mason_V1_CiStatus, now: Date = Date()) {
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

    public init(_ c: Mason_V1_ProjectCard, canAct: Bool, now: Date = Date()) {
        ci = CiCardContent(c.hasCi ? c.ci : Mason_V1_CiStatus.with { $0.state = "none" }, now: now)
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
        subscribe?()
        go(.home)
    }

    /// A state tile: that state's page, filtered to the project.
    public func openProjectState(_ p: String, state: String) {
        project = p
        subscribe?()
        go(Page.sectionPage(state) ?? .home)
    }

    /// "Releases": the Releases page for the project.
    public func openProjectReleases(_ p: String) {
        project = p
        subscribe?()
        go(.releases)
    }

    /// The health line's link, when it is a `mason://` address.
    public func openHealth(_ address: String) {
        guard let u = URL(string: address), let page = Page.from(url: u) else { return }
        go(page)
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
    /// The Express dialog for a project card. The landing view may not hold this project's card
    /// (the project filter is on another project), so the dialog then opens with no Land now rows:
    /// the Testing pause choice still works.
    public func askExpress(card c: Mason_V1_ProjectCard) {
        expressAsk = expressDialog(project: c.project)
            ?? ExpressDialog(project: c.project, rows: [], runningBatch: 0, batchTasks: [],
                             pauseActive: c.hasTestingPause && c.testingPause.active)
    }
}
