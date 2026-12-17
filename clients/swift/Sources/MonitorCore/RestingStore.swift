// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol
import Observation

/// One task's cells as its last sidebar view drew them, observed apart from the sidebar.
@MainActor
@Observable
public final class RestingCells {
    public internal(set) var cells: [ProgressCell] = []
    public init() {}
}

/// The resting cells by task id, built once per sidebar assignment (task #2845) so a lookup is a
/// dictionary read. An entry changes only when its task's cells do.
@MainActor
final class RestingStore {
    private var perTask: [UInt64: RestingCells] = [:]
    private(set) var rebuilds = 0

    func entry(_ id: UInt64) -> RestingCells {
        if let e = perTask[id] { return e }
        let e = RestingCells()
        perTask[id] = e
        return e
    }

    func rebuild(from sidebar: SidebarView?) {
        rebuilds += 1
        var seen = Set<UInt64>()
        for sec in sidebar?.sections ?? [] {
            for r in sec.rows where seen.insert(r.id).inserted {
                let e = entry(r.id)
                if e.cells != r.progress { e.cells = r.progress }
            }
        }
        for (id, e) in perTask where !seen.contains(id) {
            if e.cells.isEmpty { continue }
            e.cells = []
        }
    }
}
