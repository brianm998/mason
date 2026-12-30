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

    /// The most running batches a project's card shows.
    public static let batchCap = 3

    public struct Project {
        public let name: String
        /// The first running batches' cards, in the Landing page's order.
        public let batches: [LandingCards.BatchCard]
        /// The running batches past the cap.
        public let moreBatches: Int
        public let queuedCount: Int
        public let problems: [LandingCards.Problem]

        fileprivate init(_ card: Mason_V1_ProjectLanding) {
            name = card.project
            queuedCount = LandingCards.queuedCount(card)
            problems = LandingCards.problems(card)
            let running = LandingCards.runningBatches(card.batches)
            batches = running.prefix(LandingPreview.batchCap).map(LandingCards.batchCard)
            moreBatches = running.count - batches.count
        }
    }

    public let projects: [Project]
    public let moreProjects: Int
    public let idleLine: String?

    public var isEmpty: Bool { projects.isEmpty && idleLine == nil }

    public init(cards: [Mason_V1_ProjectLanding]) {
        let layout = LandingCards.layout(cards)
        projects = layout.cards.prefix(3).map(Project.init)
        moreProjects = layout.cards.count - projects.count
        idleLine = LandingCards.idleLine(layout.waiting)
    }
}
