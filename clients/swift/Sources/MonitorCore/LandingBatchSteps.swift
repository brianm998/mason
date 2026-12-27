// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

/// One row of the batch page's "Steps" section (#2988).
public struct LandingBatchStepRow: Equatable {
    /// The step's name, e.g. "suites" or "fixing (fix-forward)".
    public let label: String
    /// "round 2", only when the batch ran more than one round.
    public let round: String?
    /// Local start time, "14:03:07".
    public let start: String
    /// "9 min", or "running for 42 s" on the open step.
    public let duration: String
    /// "passed", "red", "landed", "parked", "running", ...
    public let outcome: String
    /// "good", "bad", "warn" or "neutral" (the classes of the history rows, and warning yellow).
    public let tone: String
    public let open: Bool
}

public enum LandingBatchSteps {
    private static let checks: Set<String> = ["lint", "build", "suites", "fast", "ci"]

    /// The steps the batch went through, earliest first. Skipped and not-yet-entered steps are
    /// not drawn: the list is what happened.
    public static func rows(
        _ steps: [Mason_V1_BatchStep], nowMs: UInt64, timeZone: TimeZone = .current
    ) -> [LandingBatchStepRow] {
        let entered = steps.enumerated().filter { $0.element.state != "skipped" && $0.element.enteredMs > 0 }
        let sorted = entered.sorted {
            $0.element.enteredMs != $1.element.enteredMs ? $0.element.enteredMs < $1.element.enteredMs : $0.offset < $1.offset
        }.map(\.element)
        let multiRound = (sorted.map(\.round).max() ?? 0) > 1
        let formatter = Format.localDateFormatter(timeZone: timeZone)
        formatter.dateFormat = "HH:mm:ss"
        return sorted.map { s in
            let open = s.state == "current"
            let start = formatter.string(from: Date(timeIntervalSince1970: Double(s.enteredMs) / 1000))
            let (outcome, tone) = outcomeText(s)
            let duration: String
            if open {
                duration = "running for \(Format.duration(ms: nowMs > s.enteredMs ? nowMs - s.enteredMs : 0))"
            } else {
                duration = Format.duration(ms: s.leftMs > s.enteredMs ? s.leftMs - s.enteredMs : 0)
            }
            return LandingBatchStepRow(
                label: s.name.isEmpty ? s.id : s.name,
                round: multiRound && s.round > 0 ? "round \(s.round)" : nil,
                start: start, duration: duration, outcome: outcome, tone: tone, open: open)
        }
    }

    static func outcomeText(_ s: Mason_V1_BatchStep) -> (String, String) {
        if s.state == "current" { return ("running", "neutral") }
        if !s.outcome.isEmpty {
            switch s.outcome {
            case "landed": return (s.outcome, "good")
            case "warned", "warn": return ("passed with warnings", "warn")
            case "parked", "failed", "abandoned", "interrupted": return (s.outcome, "bad")
            default: return (s.outcome, "neutral")
            }
        }
        if s.state == "failed" { return (checks.contains(s.id) ? "red" : "failed", "bad") }
        return (checks.contains(s.id) ? "passed" : "done", "good")
    }
}
