// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

/// #2827: what the landing views say about conflicts between waiting tasks (fields from #2826):
/// a badge per conflict, a "difficult" chip, and the batch's plan note with its held-out count.
/// Pure, so the text is tested without a view.
public enum ConflictPlan {
    public struct Badge: Equatable {
        /// "predicted" | "semantic" | "resolved"
        public var kind: String
        /// The badge text: "conflicts with #2751 (landing.rs)", "breaks literals of Task", "resolved ahead".
        public var text: String
        /// The evidence for the hover or detail line; never empty.
        public var detail: String
    }

    /// Files as one short phrase: "a.rs", "a.rs, b.rs", "a.rs, b.rs +2".
    public static func filesText(_ files: [String]) -> String {
        let shown = files.prefix(2).joined(separator: ", ")
        return files.count > 2 ? "\(shown) +\(files.count - 2)" : shown
    }

    public static func badges(_ i: Mason_V1_TaskLanding) -> [Badge] {
        i.conflicts.map { c in
            let who = c.with.isEmpty ? "base" : c.with
            let files = filesText(c.files)
            let text: String
            switch c.kind {
            case "semantic":
                text = c.evidence.isEmpty ? "semantic conflict with \(who)" : c.evidence
            case "resolved":
                text = i.resolvedAhead.isEmpty ? "resolved ahead" : "resolved ahead (\(i.resolvedAhead))"
            default:
                text = files.isEmpty ? "conflicts with \(who)" : "conflicts with \(who) (\(files))"
            }
            var detail = "\(c.kind.isEmpty ? "conflict" : c.kind) with \(who)"
            if !c.files.isEmpty { detail += " in \(c.files.joined(separator: ", "))" }
            if !c.evidence.isEmpty { detail += ": \(c.evidence)" }
            return Badge(kind: c.kind, text: text, detail: detail)
        }
    }

    /// The "difficult" chip's text with its reason; nil when the task is not difficult.
    public static func difficultChip(_ i: Mason_V1_TaskLanding) -> String? {
        i.difficult.isEmpty ? nil : "difficult: \(i.difficult)"
    }

    /// The batch's plan note, nil when it has none (ended, or an older daemon).
    public static func planNote(_ b: Mason_V1_BatchLine) -> String? {
        b.planNote.isEmpty ? nil : b.planNote
    }

    /// "5 held out", nil for none.
    public static func heldOutText(_ b: Mason_V1_BatchLine) -> String? {
        b.heldOut == 0 ? nil : "\(b.heldOut) held out"
    }

    /// The batch line's lines: the held-out count, then the plan note. The note names the held-out
    /// tasks as "#N", which the view links to their rows.
    public static func batchLines(_ b: Mason_V1_BatchLine) -> [String] {
        [heldOutText(b), planNote(b)].compactMap { $0 }
    }
}
