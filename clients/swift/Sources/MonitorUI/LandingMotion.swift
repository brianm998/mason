// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import MonitorCore
import SwiftUI

/// Task #3771: what a project's Landing card animates on: which batches, planned groups and tasks
/// it lists, in which list and order. Nothing a time or a text push changes.
struct LandingCardKey: Equatable {
    var ids: [String]

    init(_ card: Mason_V1_ProjectLanding) {
        var ids: [String] = []
        for b in LandingCards.runningBatches(card.batches) {
            ids.append("b:\(b.id)")
            let split = LandingCards.splitBranches(b)
            if split.isEmpty {
                ids += b.members.map { "b:\(b.id):t:\($0.task)" }
            } else {
                for br in split { ids += br.tasks.map { "b:\(b.id):\(br.label):t:\($0)" } }
            }
        }
        for g in LandingCards.plannedGroups(card) {
            ids.append("g:\(g.ordinal)")
            ids += g.tasks.map { "g:\(g.ordinal):t:\($0)" }
        }
        ids += LandingCards.unplanned(card).map { "q:\($0.task)" }
        self.ids = ids
    }

    /// The entries in both lists that changed their order.
    func moved(from old: LandingCardKey) -> Int { SidebarMotionMemory.moved(from: old.ids, to: ids) }
}

/// What the step strip animates on: the chips' places and marks, never a time or a round's text.
struct LandingStripChipKey: Equatable {
    var id: String
    var state: StepChipState
    var stuck: Bool

    init(_ c: StepChip) {
        id = c.id
        state = c.state
        stuck = c.stuck
    }
}

/// Decides, change by change, whether a Landing view moves: it remembers the last value it saw.
final class LandingMotionMemory<Key: Equatable> {
    private var seen: (key: Key, batch: UInt64, epoch: UInt64)?
    private var last: Animation?

    /// The animation of the step to `key`; nil changes at once, as for the first value, another
    /// batch and the first value after a reconnect. Asking again gives the same answer.
    func step(_ key: Key, batch: UInt64, epoch: UInt64, animation: (Key) -> Animation?) -> Animation? {
        if let old = seen {
            if old.batch != batch || old.epoch != epoch {
                last = nil
            } else if old.key != key {
                last = animation(old.key)
            }
        }
        seen = (key, batch, epoch)
        return last
    }
}

/// The one highlight of a step strip: it takes the place and size of the current step's chip.
struct LandingStripHighlight: ViewModifier {
    struct Chip: Equatable {
        var id: String
        /// The current step is stuck: the highlight has the alert colour.
        var alert: Bool
    }

    /// The chip the highlight is behind; nil while no step is current.
    static func chip(_ m: StepStripModel) -> Chip? {
        m.chips.first { $0.state == .current }.map { Chip(id: $0.id, alert: $0.stuck) }
    }

    @Environment(\.theme) private var theme
    let chip: Chip?
    let namespace: Namespace.ID
    let animation: Animation?
    let key: [LandingStripChipKey]

    func body(content: Content) -> some View {
        content
            .background(alignment: .topLeading) {
                if let chip {
                    RoundedRectangle(cornerRadius: 4)
                        .fill((chip.alert ? theme.attention : theme.accent).opacity(0.18))
                        .matchedGeometryEffect(id: chip.id, in: namespace, isSource: false)
                }
            }
            .animation(animation, value: key)
    }
}
