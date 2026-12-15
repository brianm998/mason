// SPDX-License-Identifier: GPL-3.0-or-later

import MonitorCore
import SwiftUI

/// The page a row of the phone's sidebar pushed. The pages are the Mac monitor's own, laid out in
/// one narrow column (`compact`), so a page added there reaches the phone unless it is in
/// `PhoneLayout.phoneHasNo`.
struct PhoneDetailScreen: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let page: Page
    @Environment(\.iosChrome) var ios

    var body: some View {
        Group {
            switch page {
            case .home: HomePage(model: model, compact: true)
            case .task(let id): TaskDetailPage(model: model, id: id, compact: true)
            case .landing:
                ScrollViewReader { proxy in
                    ScrollView {
                        LandingPage(model: model, compact: true)
                    }
                    .scrollToLandingFocus(model: model, proxy: proxy, anchor: .top)
                }
            case .landed: LandedPage(model: model, compact: true)
            case .releases: ReleasesPage(model: model, readOnly: true)
            case .release(let id): ReleaseBuildPage(model: model, id: id, readOnly: true)
            case .downloads: DownloadsPage(model: model, readOnly: true)
            case .landingBatch(let id): LandingBatchPage(model: model, id: id, compact: true)
            case .landingHistory(let p): LandingHistoryPage(model: model, project: p, compact: true)
            case .landingDebts(let p): LandingDebtsPage(model: model, project: p, compact: true)
            case .usage: ProvidersPage(model: model, compact: true)
            case .health: HealthPage(model: model, compact: true)
            case .graph: TaskGraphPage(model: model, compact: true)
            case .timeline: TimelinePage(model: model, compact: true)
            case .settings: if let ios { ios.settings(model) } else { SettingsPage(model: model, compact: true) }
            case .section(let name): SectionPage(model: model, name: name, compact: true)
            case .pipeline:
                // Graph editing is not on a phone (`PhoneLayout.phoneHasNo`).
                Text("The pipeline graph is edited in the Mac monitor.")
                    .font(theme.body()).foregroundStyle(theme.muted).padding(theme.spacingLarge)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .background(theme.background)
    }
}

/// "Sessions (all projects): 3 of 4 [-] 4 [+]" for a narrow screen: the words on one line, the
/// buttons under them. It sends what the Mac's stepper sends (`MonitorModel.stepSessionLimit`).
struct PhoneSessionStepper: View {
    @Environment(\.theme) var theme
    let model: MonitorModel

    var body: some View {
        let used = model.home?.sessionsUsed ?? 0
        let limit = model.home?.sessionsLimit ?? 0
        VStack(alignment: .leading, spacing: theme.spacingSmall) {
            Text("Sessions (all projects): \(used) of \(limit)").font(theme.body())
            HStack(spacing: theme.spacing) {
                Button { model.stepSessionLimit(by: -1) } label: { Image(systemName: "minus") }
                    .accessibilityLabel("Fewer sessions")
                    .accessibilityIdentifier("sessions:decrease")
                Text("\(limit)").font(theme.body(.semibold))
                Button { model.stepSessionLimit(by: 1) } label: { Image(systemName: "plus") }
                    .accessibilityLabel("More sessions")
                    .accessibilityIdentifier("sessions:increase")
            }
            .buttonStyle(.bordered)
            Text("Lowering the limit never stops anything running; it holds back new work until the count falls.")
                .font(theme.small()).foregroundStyle(theme.muted)
        }
        .accessibilityIdentifier("sessions")
    }
}
