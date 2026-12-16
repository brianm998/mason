// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

/// Rows stay in daemon order for the lifetime of this sidebar. Keep fields separate so
/// a match cannot straddle two fields. Section state is also the sidebar header identity.
final class SidebarSearchIndex {
    private struct TextFields {
        let project: String
        let key: String
        let title: String

        init(_ row: TaskRow) {
            project = row.project.lowercased()
            key = row.key.lowercased()
            title = row.title.lowercased()
        }
    }

    private let sections: [SidebarSection]
    private let fields: [[TextFields]]
    private(set) var bodyBuilds = 0
    private var bodies: [[String]]?
    private(set) var query: SearchState?
    private(set) var results: [String: [TaskRow]] = [:]

    init(_ sections: [SidebarSection]) {
        self.sections = sections
        fields = sections.map { $0.rows.map(TextFields.init) }
    }

    func filter(by search: SearchState, onSection: () -> Void) {
        // Body search can turn on before the daemon sends the next sidebar.
        if search.wantsRowBodies && bodies == nil {
            bodyBuilds += 1
            bodies = sections.map { $0.rows.map { $0.body.lowercased() } }
        }
        let needle = search.text.trimmingCharacters(in: .whitespaces).lowercased()
        for (i, section) in sections.enumerated() {
            onSection()
            results[section.state] = section.rows.enumerated().compactMap { j, row in
                let text = fields[i][j]
                if search.inName && (text.project.contains(needle) || text.key.contains(needle)) { return row }
                if search.inTitle && text.title.contains(needle) { return row }
                if search.inBody && bodies?[i][j].contains(needle) == true { return row }
                return nil
            }
        }
        query = search
    }
}
