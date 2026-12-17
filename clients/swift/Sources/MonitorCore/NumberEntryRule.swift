// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// What typing a number into a monitor control means: the text is trimmed, read as a whole number
/// and kept only inside the control's range. Anything else is not sent.
public enum NumberEntryRule {
    public enum Outcome: Equatable {
        case value(Int)
        /// Not sent; the text is the hint shown under the field ("1 to 200").
        case invalid(String)
    }

    /// The hint shown for a range: "1 to 200".
    public static func hint(_ range: ClosedRange<Int>) -> String { "\(range.lowerBound) to \(range.upperBound)" }

    public static func parse(_ text: String, range: ClosedRange<Int>) -> Outcome {
        let t = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let n = Int(t), range.contains(n) else { return .invalid(hint(range)) }
        return .value(n)
    }
}
