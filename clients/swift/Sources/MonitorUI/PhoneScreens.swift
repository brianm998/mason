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
            case .diagnosis(let id): DiagnosisPage(model: model, id: id)
            case .landingBatch(let id): LandingBatchPage(model: model, id: id, compact: true)
            case .landingHistory(let p): LandingHistoryPage(model: model, project: p, compact: true)
            case .landingDebts(let p): LandingDebtsPage(model: model, project: p, compact: true)
            case .landingQueue(let p): LandingQueuePage(model: model, project: p, compact: true)
            case .usage: ProvidersPage(model: model, compact: true)
            case .health: HealthPage(model: model, compact: true)
            case .graph: TaskGraphPage(model: model, compact: true)
            case .timeline: TimelinePage(model: model, compact: true)
            case .hosts:
                // The phones keep their own navigation (`feature.hosts-page`).
                Text("The Hosts page is in the desktop monitor.")
                    .font(theme.body()).foregroundStyle(theme.muted).padding(theme.spacingLarge)
            case .projects:
                // The phones get the Project view in a follow-up (`feature.project-view`).
                Text("The Project view is in the desktop monitor.")
                    .font(theme.body()).foregroundStyle(theme.muted).padding(theme.spacingLarge)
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

