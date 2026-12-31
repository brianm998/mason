// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

/// One row of the flaky tests list (#4842): a quarantined flaky test of a base branch, in words.
public struct FlakyTestRow: Equatable, Sendable, Identifiable {
    public var id: String { "\(suite) \(test)" }
    public let test: String
    public let suite: String
    /// "flaked in 3 tasks in 7 days".
    public let flakes: String
    /// "last seen 2 h ago"; empty when not known.
    public let lastSeen: String
    /// 0: no fix task.
    public let fixTask: UInt64
    /// "fix #7 (developing)" or "no fix task".
    public let fix: String
    public let cause: String
    /// "Quarantined by a person"; empty otherwise.
    public let byPerson: String

    public init(_ t: Mason_V1_FlakyTest, now: Date = Date()) {
        test = t.test
        suite = t.suite
        flakes = "flaked in \(t.flakes) task\(t.flakes == 1 ? "" : "s") in 7 days"
        lastSeen = t.lastSeenMs == 0
            ? "" : "last seen " + CiCardContent.ago(now.timeIntervalSince1970 - Double(t.lastSeenMs) / 1000)
        fixTask = t.fixTask
        let state = t.fixState.replacingOccurrences(of: "_", with: " ")
        if t.fixTask == 0 {
            fix = "no fix task"
        } else {
            fix = "fix #\(t.fixTask)" + (state.isEmpty ? "" : " (\(state))")
        }
        cause = FlakyTestRow.causeWords(t.cause)
        byPerson = t.byPerson ? "Quarantined by a person" : ""
    }

    /// A cause a newer daemon may add reads as not known.
    public static func causeWords(_ cause: String) -> String {
        switch cause {
        case "race": return "Race in the code"
        case "test": return "The test itself"
        case "outside": return "Outside the code"
        default: return "Cause not known yet"
        }
    }
}
