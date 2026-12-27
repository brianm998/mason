// SPDX-License-Identifier: GPL-3.0-or-later

import MonitorCore
import SwiftUI

/// Task #3769: what a card grid animates on: which tasks it shows, in which order. Nothing a
/// title, a progress push or a resize changes.
struct CardGridKey: Equatable {
    var ids: [UInt64]

    init(_ rows: [TaskRow]) { ids = rows.map(\.id) }

    /// The number of cards in both lists that changed place.
    func moved(from old: CardGridKey) -> Int {
        let was = Dictionary(old.ids.enumerated().map { ($0.element, $0.offset) }, uniquingKeysWith: { a, _ in a })
        return ids.enumerated().reduce(0) { sum, c in
            if let at = was[c.element], at != c.offset { return sum + 1 }
            return sum
        }
    }
}

/// Decides, change by change, how a grid's cards move: it remembers the last list it saw.
final class CardGridMotionMemory {
    private struct Seen: Equatable {
        var key: CardGridKey
        var project: String
        var epoch: UInt64
        var loaded: Bool
    }

    private var seen: Seen?
    private var last: Animation?

    /// The animation of the step to `key`; nil places the cards at once, as for the first list,
    /// another project and the first list after a reconnect. Asking again gives the same answer.
    func step(_ key: CardGridKey, project: String, epoch: UInt64, loaded: Bool, motion: Motion) -> Animation? {
        let new = Seen(key: key, project: project, epoch: epoch, loaded: loaded)
        if new == seen { return last }
        if let old = seen, old.loaded, loaded, old.project == project, old.epoch == epoch {
            last = motion.move(count: key.moved(from: old.key))
        } else {
            last = nil
        }
        seen = new
        return last
    }
}
