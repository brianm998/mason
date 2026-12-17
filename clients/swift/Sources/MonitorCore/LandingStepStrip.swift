// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol

/// How a step reads in the strip.
public enum StepChipState: Equatable {
    case done, current, pending, failed
}

/// How a line or chip is painted: normal, the warn colour, or the alert colour.
public enum StepStyle: Equatable {
    case normal, warn, stuck
}

public struct StepChip: Equatable {
    public let id: String
    public let name: String
    public let state: StepChipState
    /// "round 2", only for a step the batch entered again.
    public let round: String?
    /// The stuck step: drawn in the alert colour.
    public let stuck: Bool
}

public struct StepStripLine: Equatable {
    public let text: String
    public let style: StepStyle

    public init(text: String, style: StepStyle) {
        self.text = text
        self.style = style
    }
}

/// The step strip of one live batch (#2660): the planned steps, the current one's progress, the
/// time in it, and a stuck or waiting step. Nil for a batch without `steps` (an older daemon):
/// the views then draw today's display.
public struct StepStripModel: Equatable {
    /// Planned steps in order, skipped ones left out, one chip per step (a re-entered step once).
    public let chips: [StepChip]
    public let currentName: String?
    /// "step 3 of 9": the strip when there is no room for the row.
    public let narrowText: String?
    /// "suite 2 of 5", "split run 3 of ~5".
    public let progressText: String?
    /// 0...1 for the bar; nil without progress.
    public let progressFraction: Double?
    /// "In suites for 14 min (usually ~6 min)".
    public let timeText: String?
    /// Under the current step, stuck reason first, then waiting, then time, then detail.
    public let lines: [StepStripLine]
    /// The batch's own style (header colour).
    public let style: StepStyle
}

public enum LandingStepStrip {
    public static func model(_ b: Mason_V1_BatchLine, nowMs: UInt64) -> StepStripModel? {
        guard !b.steps.isEmpty else { return nil }
        let style: StepStyle = b.severity == "stuck" ? .stuck : (b.severity == "warn" ? .warn : .normal)
        let cur: Mason_V1_BatchCurrentStep? = b.hasCurrentStep ? b.currentStep : nil
        let currentId = cur?.id ?? b.steps.last { $0.state == "current" }?.id
        let stuckId = style == .stuck ? (b.stuckStep.isEmpty ? currentId : b.stuckStep) : nil

        var order: [String] = []
        var last: [String: Mason_V1_BatchStep] = [:]
        var maxRound: [String: UInt32] = [:]
        for s in b.steps where s.state != "skipped" {
            if last[s.id] == nil { order.append(s.id) }
            last[s.id] = s
            maxRound[s.id] = max(maxRound[s.id] ?? 0, s.round)
        }
        let chips: [StepChip] = order.compactMap { id in
            guard let s = last[id] else { return nil }
            let state: StepChipState
            switch s.state {
            case "done": state = .done
            case "current": state = .current
            case "failed": state = .failed
            default: state = .pending
            }
            let r = maxRound[id] ?? 0
            return StepChip(id: id, name: s.name.isEmpty ? id : s.name, state: state,
                            round: r > 1 ? "round \(r)" : nil, stuck: id == stuckId)
        }

        let name = cur.map { $0.name.isEmpty ? $0.id : $0.name }
            ?? chips.first { $0.state == .current }?.name
        var narrow: String?
        if let c = cur, c.total > 0 {
            narrow = "step \(c.index) of \(c.total)"
        } else if let i = chips.firstIndex(where: { $0.state == .current }) {
            narrow = "step \(i + 1) of \(chips.count)"
        }

        var progressText: String?
        var fraction: Double?
        if let c = cur, c.hasProgress {
            let p = c.progress
            let unit = p.unit.isEmpty ? "" : "\(p.unit) "
            progressText = "\(unit)\(p.done) of \(p.approximate ? "~" : "")\(p.total)"
            if p.total > 0 { fraction = min(1, Double(p.done) / Double(p.total)) }
        }

        var timeText: String?
        if let c = cur, let n = name, c.enteredMs > 0 {
            var t = "In \(n) for \(LandingCardText.duration(nowMs > c.enteredMs ? nowMs - c.enteredMs : 0))"
            if c.typicalMs > 0 { t += " (usually ~\(max(1, c.typicalMs / 60_000)) min)" }
            timeText = t
        }

        var lines: [StepStripLine] = []
        if style != .normal && !b.severityReason.isEmpty {
            lines.append(StepStripLine(text: b.severityReason, style: style))
        }
        if let w = cur?.waiting, !w.isEmpty { lines.append(StepStripLine(text: "waiting: \(w)", style: .normal)) }
        if let t = timeText { lines.append(StepStripLine(text: t, style: .normal)) }
        if let d = cur?.detail, !d.isEmpty { lines.append(StepStripLine(text: d, style: .normal)) }

        return StepStripModel(chips: chips, currentName: name, narrowText: narrow, progressText: progressText,
                              progressFraction: fraction, timeText: timeText, lines: lines, style: style)
    }

    /// The time-in-phase line: per step when the daemon sends steps, else today's per-phase line.
    public static func timingLine(_ b: Mason_V1_BatchLine, nowMs: UInt64) -> String {
        model(b, nowMs: nowMs)?.timeText ?? LandingCardText.timing(b)
    }
}
