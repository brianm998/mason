// SPDX-License-Identifier: GPL-3.0-or-later

import MonitorCore
import SwiftUI

/// Task #3773: whose progress a bar shows. A change of it is a new bar, not a growth of the old one.
struct ProgressMotionContext: Equatable {
    var task: UInt64 = 0
    var step: String = ""
    /// The connection and project of the view the cells came from (`TaskProgress.stamp`).
    var stamp = ProgressStamp()
}

/// Decides, change by change, how a progress fill moves: it remembers the last value it saw. A
/// fill only grows with motion; the first value, another context and a smaller value are set at once.
final class ProgressMotionMemory {
    struct Step: Equatable {
        /// For the fill's width (and the live tip's place); nil sets it at once.
        var grow: Animation?
        /// For the tint; nil changes it at once.
        var fade: Animation?
    }

    private struct Seen: Equatable {
        var context: ProgressMotionContext
        var fraction: Double
        var tint: Color?
    }

    private var seen: Seen?
    private var same = false
    private var grew = false

    /// Asking again for the same value gives the same answer.
    func step(_ fraction: Double, context: ProgressMotionContext, tint: Color? = nil, motion: Motion) -> Step {
        let new = Seen(context: context, fraction: fraction, tint: tint)
        if new != seen {
            same = seen?.context == context
            grew = same && fraction > (seen?.fraction ?? 0)
            seen = new
        }
        return Step(grow: grew ? motion.normal : nil, fade: same ? motion.normal : nil)
    }
}

/// Keeps one fill's memory and hands its step to the fill.
struct ProgressMotion<Content: View>: View {
    @Environment(\.motion) private var motion
    @State private var memory = ProgressMotionMemory()
    let fraction: Double
    var context = ProgressMotionContext()
    var tint: Color?
    @ViewBuilder let content: (ProgressMotionMemory.Step) -> Content

    var body: some View {
        content(memory.step(fraction, context: context, tint: tint, motion: motion))
    }
}
