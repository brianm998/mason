// SPDX-License-Identifier: GPL-3.0-or-later

import MasonTokens
import MonitorCore
import SwiftUI

/// Task #3767: what the motion of a task list depends on. `ids` is the value the list animates
/// on: which entries there are and in what order, never what a row says.
struct SidebarMotionInput: Equatable {
    var ids: [String]
    /// Which sections are open, by state.
    var open: [String: Bool]
    /// The search text, and whether a search narrows the list.
    var search: String
    var searching: Bool
    var project: String
    /// `MonitorModel.sidebarListEpoch`.
    var epoch: UInt64
}

extension SidebarMotionInput {
    /// The sidebar's list, as `entries` draws it.
    @MainActor init(model: MonitorModel, entries: [SidebarEntry]) {
        let sections = model.sidebar?.sections ?? []
        self.init(
            ids: entries.map(\.id),
            open: Dictionary(sections.map { ($0.state, model.isExpanded($0)) }, uniquingKeysWith: { a, _ in a }),
            search: model.search.text, searching: model.search.isActive,
            project: model.project, epoch: model.sidebarListEpoch)
    }

    /// The iPhone's Tasks tab: a header per section shown, then its rows while it is open or
    /// being searched.
    @MainActor init(model: MonitorModel, query: String, collapsed: Set<String>) {
        var ids: [String] = []
        var open: [String: Bool] = [:]
        for sec in model.sidebar?.sections ?? [] {
            open[sec.state] = !collapsed.contains(sec.state)
            let rows = sec.rows.filter { PhoneSearch.matches($0, query: query) }
            if !query.isEmpty && rows.isEmpty { continue }
            ids.append(SidebarEntry.headerId(sec.state))
            if !collapsed.contains(sec.state) || !query.isEmpty { ids += rows.map { "r:\($0.id)" } }
        }
        self.init(
            ids: ids, open: open, search: query, searching: !query.isEmpty,
            project: model.project, epoch: model.sidebarListEpoch)
    }
}

/// Task #3780: how the sidebar goes to a section a tile asked for.
struct SidebarScroll: Equatable {
    /// Nil jumps.
    var animation: Animation?
    /// The wait before scrolling; 0 is the next main-queue turn.
    var delayMs: Int

    /// `appeared`: the panel appears with the target already set, a first view, which does not move.
    /// `unfolds`: a section opens for the same click, so its rows finish unfolding first and the
    /// scroll ends at the header, not short of it.
    init(motion: Motion, appeared: Bool, unfolds: Bool) {
        animation = appeared ? nil : motion.normal
        delayMs = unfolds && animation != nil ? MasonTokens.motionNormal : 0
    }
}

/// Decides, change by change, how a task list moves: it remembers the last input it saw.
final class SidebarMotionMemory {
    private var input: SidebarMotionInput?
    private var animation: Animation?
    /// Counts the scrolls asked for; only the latest runs.
    private(set) var scrollTick = 0

    func nextScroll() -> Int {
        scrollTick += 1
        return scrollTick
    }

    /// The animation of the change to `new`; nil changes at once. Asking again for the same input
    /// gives the same answer.
    func step(_ new: SidebarMotionInput, motion: Motion) -> Animation? {
        if let old = input, old != new {
            animation = Self.animation(from: old, to: new, motion: motion)
        }
        input = new
        return animation
    }

    private static func animation(from old: SidebarMotionInput, to new: SidebarMotionInput, motion: Motion) -> Animation? {
        // Results follow typing at once; another project or a resent list is a new list.
        if new.searching || old.search != new.search || old.project != new.project || old.epoch != new.epoch {
            return nil
        }
        // The owner folded or unfolded a section.
        if new.open.contains(where: { state, open in old.open[state].map { $0 != open } ?? false }) {
            return motion.normal
        }
        guard old.ids != new.ids else { return nil }
        return motion.move(count: moved(from: old.ids, to: new.ids))
    }

    /// The entries in both lists that changed their order. One that only shifts because another
    /// entered, left or passed it is not counted.
    static func moved(from old: [String], to new: [String]) -> Int {
        new.difference(from: old).inferringMoves().insertions.reduce(0) { sum, change in
            if case .insert(_, _, let from) = change, from != nil { return sum + 1 }
            return sum
        }
    }
}
