// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

/// Why a landing batch is red and how its suites ran (#2772): the words for the batch page's
/// "Red tests" section and per-suite scope, placement and wait/run bar. Pure, so they are tested
/// without a screen. An older daemon sends no `red_tests` or `suite_runs`; then nothing is shown.
public enum LandingExplain {
    /// One verdict chip.
    public struct Chip: Equatable, Sendable {
        public let text: String
        /// "bad", "warn", "good" or "neutral": the colour class.
        public let tone: String
    }

    /// The chips of a red test: rerun (`real` / `flaky`) then base (`green at base`,
    /// `red at base: excused`). A verdict the daemon did not reach adds no chip.
    public static func chips(_ t: Mason_V1_RedTest) -> [Chip] {
        var out: [Chip] = []
        // A warning-only test stops no work: what would be red is warning yellow.
        let bad = isWarning(t) ? "warn" : "bad"
        switch t.rerun {
        case "reproduced": out.append(Chip(text: "real", tone: bad))
        case "passed": out.append(Chip(text: "flaky", tone: "neutral"))
        default: break
        }
        // The daemon's words for the base (#3572); an older daemon sends none.
        if !t.baseVerdict.isEmpty {
            let tone = t.base == "red" ? "good" : t.base == "red_different" ? bad : "neutral"
            out.append(Chip(text: t.baseVerdict, tone: tone))
            return out
        }
        switch t.base {
        case "green": out.append(Chip(text: "green at base", tone: "neutral"))
        case "red": out.append(Chip(text: "red at base: excused", tone: "good"))
        case "red_different": out.append(Chip(text: "red differently at base", tone: bad))
        default: break
        }
        return out
    }

    public static func isWarning(_ t: Mason_V1_RedTest) -> Bool { t.outcome == "warned" }

    /// "#12 (touches the same file)" for each suspect, joined.
    public static func suspects(_ t: Mason_V1_RedTest) -> String {
        t.suspects.map { $0.reason.isEmpty ? "#\($0.task)" : "#\($0.task) (\($0.reason))" }.joined(separator: ", ")
    }

    /// "parked #2729", "excused", "flaky", "unresolved", "warning only"; empty when the daemon gave none.
    public static func outcome(_ t: Mason_V1_RedTest) -> String {
        if isWarning(t) { return "warning only" }
        if t.outcome == "parked", !t.parkedTasks.isEmpty {
            return "parked " + t.parkedTasks.map { "#\($0)" }.joined(separator: " ")
        }
        return t.outcome
    }

    /// The row's heading: "suite: name".
    public static func title(_ t: Mason_V1_RedTest) -> String {
        t.suite.isEmpty ? t.name : "\(t.suite): \(t.name)"
    }

    /// The split runs that reproduced it, as the batch page's tree numbers them: "split run 3".
    /// Returns (index, text) so the view can scroll to the row.
    public static func reproducers(_ t: Mason_V1_RedTest) -> [(index: Int, text: String)] {
        t.reproducedBy.filter { $0.reproduced }.map { (Int($0.split), "split run \($0.split + 1)") }
    }

    /// Red tests worst first: real before flaky before the rest, then by name.
    public static func ordered(_ ts: [Mason_V1_RedTest]) -> [Mason_V1_RedTest] {
        func rank(_ t: Mason_V1_RedTest) -> Int { t.rerun == "reproduced" ? 0 : t.rerun == "passed" ? 1 : 2 }
        return ts.sorted { (rank($0), $0.suite, $0.name) < (rank($1), $1.suite, $1.name) }
    }

    // MARK: suites

    /// "whole: .mason/mason.toml changed (#2729)" / "narrowed 420 of ~5,089": the daemon writes
    /// the sentence; an empty one is not shown.
    public static func scope(_ r: Mason_V1_BatchSuiteRun) -> String { r.scope.trimmingCharacters(in: .whitespaces) }

    /// "on marmot: GitHub full (~13 min there, took 35)"; empty when the daemon gave none.
    public static func placement(_ r: Mason_V1_BatchSuiteRun) -> String { r.placed.trimmingCharacters(in: .whitespaces) }

    /// Its failures were all in warning-only groups.
    public static func isWarning(_ r: Mason_V1_BatchSuiteRun) -> Bool { r.result == "warn" || r.result == "warned" }

    /// The suite's line heading: "cargo-workspace (round 2, red)".
    public static func suiteHead(_ r: Mason_V1_BatchSuiteRun) -> String {
        let result = isWarning(r) ? "warning" : r.result
        let extra = [r.round.isEmpty ? "" : "round \(r.round)", result].filter { !$0.isEmpty }.joined(separator: ", ")
        return extra.isEmpty ? r.suite : "\(r.suite) (\(extra))"
    }

    /// True for a segment that is time spent waiting (queued, for a runner, for a slot).
    public static func isWait(_ s: Mason_V1_BatchSuiteSegment) -> Bool {
        let p = s.phase.lowercased()
        return p.contains("wait") || p.contains("queue") || p.contains("pickup")
    }

    /// Wait and run shares of a suite's time, each 0...1 and adding to 1; both 0 with no time.
    public static func barShares(_ r: Mason_V1_BatchSuiteRun) -> (wait: Double, run: Double) {
        let wait = r.segments.filter(isWait).reduce(UInt64(0)) { $0 + $1.durationMs }
        let run = r.segments.filter { !isWait($0) }.reduce(UInt64(0)) { $0 + $1.durationMs }
        let total = Double(wait + run)
        guard total > 0 else { return (0, 0) }
        return (Double(wait) / total, Double(run) / total)
    }

    /// "waited 4 min, ran 31 min"; empty without segments.
    public static func barText(_ r: Mason_V1_BatchSuiteRun) -> String {
        guard !r.segments.isEmpty else { return "" }
        let wait = r.segments.filter(isWait).reduce(UInt64(0)) { $0 + $1.durationMs }
        let run = r.segments.filter { !isWait($0) }.reduce(UInt64(0)) { $0 + $1.durationMs }
        return "waited \(Format.duration(ms: wait)), ran \(Format.duration(ms: run))"
    }
}
