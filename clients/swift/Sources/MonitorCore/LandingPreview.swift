// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol

/// The bounded preview of the Landing page shown on Home.
public struct LandingPreview {
    /// A Home landing card is at least this many task cards (size S) wide (#3166).
    public static let cardWidthInTaskCards: Double = 2

    /// The Home grid's minimum column width: the task cards' width times the factor, plus the card's padding.
    public static func cardMinimumWidth(zoom: Double, spacing: Double) -> Double {
        cardWidthInTaskCards * TaskCardSize.s.box(zoom: zoom).width + 2 * spacing
    }

    public struct Project {
        public let name: String
        public let batchSummaries: [String]
        /// The running batches' ids, in the order of `batchSummaries` (a tap opens the batch page).
        public let batchIds: [UInt64]
        /// The running batches' severity ("ok", "warn", "stuck"), in the same order: a stuck one is painted.
        public let batchSeverities: [String]
        /// The running batches themselves (their step strips).
        public let batches: [Mason_V1_BatchLine]
        /// Per running batch with a GitHub piece: the one compact link and the rest for a menu.
        public let githubHeaders: [(first: GithubLink, rest: [GithubLink])]
        public let queuedCount: Int
        public let attentionLines: [String]
        public let tasks: [Mason_V1_TaskLanding]
        public let moreTasks: Int

        fileprivate init(_ card: Mason_V1_ProjectLanding) {
            name = card.project
            queuedCount = LandingCards.queuedCount(card)
            attentionLines = [LandingCards.drainHold(card)].compactMap { $0 }
                + card.freezes.flatMap { ["Frozen: \($0.reason)"] + LandingCards.freezeLines($0) }
                + LandingCards.holdLines(card).map { "Held: \($0)" }

            let batches = card.batches.filter(\.running)
            githubHeaders = batches.compactMap(GithubLinks.header)
            batchIds = batches.map(\.id)
            batchSeverities = batches.map(\.severity)
            self.batches = batches
            let taskLists = batches.map { $0.members.isEmpty ? $0.tasks : $0.members.map(\.task) }
            batchSummaries = zip(batches, taskLists).map { batch, ids in
                let phase = batch.phaseWords.isEmpty
                    ? (batch.stateText.isEmpty ? batch.phase : batch.stateText)
                    : batch.phaseWords
                let count = "\(ids.count) task\(ids.count == 1 ? "" : "s")"
                return ["Batch #\(batch.id)", phase, count].filter { !$0.isEmpty }.joined(separator: " · ")
            }
            let taskIDs = taskLists.flatMap { $0 }
            tasks = taskIDs.prefix(4).map { id in
                card.items.first { $0.task == id } ?? .with {
                    $0.task = id; $0.key = "#\(id)"; $0.project = card.project; $0.status = "in_batch"
                }
            }
            moreTasks = taskIDs.count - tasks.count
        }
    }

    public let projects: [Project]
    public let moreProjects: Int
    public let waitingLine: String?

    public var isEmpty: Bool { projects.isEmpty && waitingLine == nil }

    public init(cards: [Mason_V1_ProjectLanding]) {
        let layout = LandingCards.layout(cards)
        projects = layout.cards.prefix(3).map(Project.init)
        moreProjects = layout.cards.count - projects.count
        waitingLine = layout.waiting.isEmpty ? nil : "Waiting: " + layout.waiting.joined(separator: ", ")
    }
}
