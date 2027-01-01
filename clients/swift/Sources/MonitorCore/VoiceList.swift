// SPDX-License-Identifier: GPL-3.0-or-later

import Observation

/// The picker observes names even when it opens before the OS finishes enumerating voices.
@MainActor
@Observable
public final class VoiceList<Voice> {
    public private(set) var names: [String] = []
    @ObservationIgnored private var byName: [String: Voice] = [:]
    @ObservationIgnored private(set) var loading: Task<Void, Never>?

    public init(fetch: @escaping @Sendable () -> [(String, Voice)]) {
        let work = Task.detached(priority: .utility) {
            Dictionary(fetch(), uniquingKeysWith: { first, _ in first })
        }
        loading = Task {
            byName = await work.value
            names = byName.keys.sorted()
        }
    }

    /// A nil voice leaves the utterance on the system default, including during startup.
    public func named(_ name: String) -> Voice? {
        byName[name]
    }
}
