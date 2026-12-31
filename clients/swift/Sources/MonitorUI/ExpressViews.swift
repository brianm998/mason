// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import MonitorCore
import SwiftUI

/// The one Express button of a project's landing card (#2820): owner devices only. It says
/// "Resume testing" while a pause is on, and is emphasised where the queue looks stuck.
struct ExpressButton: View {
    let model: MonitorModel
    let project: String

    var body: some View {
        if let c = model.landingCard(project), model.landingCardActions(c).contains("express") {
            let label = model.expressLabel(c)
            if model.activeTestingPause(c) != nil {
                Button(label) { model.askResumeTesting(project: project) }
                    .buttonStyle(.bordered)
                    .accessibilityIdentifier("express:\(project)")
                    .help("End the testing pause")
            } else if model.expressEmphasised(c) {
                Button(label) { model.askExpress(project: project) }
                    .buttonStyle(.borderedProminent)
                    .accessibilityIdentifier("express:\(project)")
                    .help(c.offerReason.isEmpty ? "Land tasks now or pause testing" : c.offerReason)
            } else {
                Button(label) { model.askExpress(project: project) }
                    .buttonStyle(.bordered)
                    .accessibilityIdentifier("express:\(project)")
                    .help("Land tasks now or pause testing")
            }
        }
    }
}

/// The dialog: the question and two choices, then the Land now list. A plain view over the dialog
/// model so it can be drawn offscreen.
struct ExpressDialogView: View {
    @Binding var dialog: ExpressDialog
    let pause: () -> Void
    let end: () -> Void
    let confirm: () -> Void
    let cancel: () -> Void
    @Environment(\.theme) private var theme
    @Environment(\.features) private var features

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacing) {
            Text("Express: \(dialog.project)").font(theme.title())
            switch dialog.screen {
            case .choose: choose
            case .landNow: list
            }
        }
        .padding(theme.spacingLarge)
        .frame(minWidth: features.sheetMinimum(460).map { CGFloat($0) }, maxHeight: dialogMaxHeight)
    }

    private var choose: some View {
        VStack(alignment: .leading, spacing: theme.spacing) {
            Text(ExpressDialog.question).font(theme.body()).fixedSize(horizontal: false, vertical: true)
            // One row, Cancel at the far edge; one above the other where they do not fit.
            ViewThatFits(in: .horizontal) {
                HStack {
                    choices
                    Spacer()
                    chooseCancel
                }
                VStack(alignment: .leading, spacing: theme.spacing) {
                    choices
                    chooseCancel
                }
            }
        }
    }

    @ViewBuilder private var choices: some View {
        Button("Land now") { dialog.screen = .landNow }.reportFrame("express-land-now")
            .accessibilityIdentifier("express:choose-land-now")
        if dialog.pauseActive {
            Button("End the testing pause", action: end).accessibilityIdentifier("express:end-pause")
        } else {
            Button("Testing pause", action: pause).accessibilityIdentifier("express:choose-pause")
        }
    }

    private var chooseCancel: some View {
        Button("Cancel", role: .cancel, action: cancel)
            .reportFrame("express-cancel")
            .accessibilityIdentifier("express:cancel")
    }

    private var list: some View {
        VStack(alignment: .leading, spacing: theme.spacing) {
            ScrollView {
                VStack(alignment: .leading, spacing: theme.spacing) {
                    Toggle("Check all", isOn: Binding(get: { dialog.allChecked }, set: { dialog.setAll($0) }))
                        .accessibilityIdentifier("express:check-all")
                    if !dialog.batchRows.isEmpty {
                        Text("Running batch \(dialog.runningBatch)").font(theme.body(.semibold))
                        ForEach(dialog.batchRows, id: \.task) { rowView($0) }
                    }
                    if !dialog.queuedRows.isEmpty {
                        Text("Queued").font(theme.body(.semibold))
                        ForEach(dialog.queuedRows, id: \.task) { rowView($0) }
                    }
                    if dialog.rows.isEmpty { Text("Nothing is landing here.").font(theme.small()).foregroundStyle(theme.muted) }
                    ForEach(dialog.outcomeLines, id: \.self) { Text($0).font(theme.small()).foregroundStyle(theme.muted) }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .frame(minHeight: 120, idealHeight: 360, maxHeight: .infinity)
            .accessibilityIdentifier("express:scroll")
            if let why = dialog.blocker { Text(why).font(theme.small()).foregroundStyle(theme.muted) }
            HStack {
                Spacer()
                Button("Cancel", role: .cancel, action: cancel).accessibilityIdentifier("express:cancel")
                Button("Land now", action: confirm).disabled(dialog.blocker != nil)
                    .accessibilityIdentifier("express:confirm")
            }
        }
    }

    private func rowView(_ r: ExpressRow) -> some View {
        Toggle(isOn: Binding(get: { dialog.checked.contains(r.task) }, set: { _ in dialog.toggle(r.task) })) {
            VStack(alignment: .leading, spacing: 2) {
                Text("\(r.key) \(r.title)").font(theme.body())
                Text(r.outcome).font(theme.small()).foregroundStyle(theme.muted)
            }
        }
        .disabled(!r.canLand)
        .accessibilityIdentifier("express:task:\(r.task)")
    }
}

/// The yellow "Testing paused" label of a paused project's landing card.
struct TestingPausedPill: View {
    let model: MonitorModel
    let project: String
    @Environment(\.theme) private var theme

    var body: some View {
        if let c = model.landingCard(project), model.activeTestingPause(c) != nil {
            Text(TestingPauseText.pausedLabel)
                .font(theme.small()).bold()
                .foregroundStyle(theme.attention)
                .padding(.horizontal, 8).padding(.vertical, 2)
                .background(Capsule().fill(theme.attentionTint))
                .accessibilityIdentifier("testing-paused:\(project)")
        }
    }
}

/// Resume testing's own confirmation: the pause's progress and what resuming does.
struct ResumeTestingDialogView: View {
    let dialog: ResumeTestingDialog
    let confirm: () -> Void
    let cancel: () -> Void
    @Environment(\.theme) private var theme
    @Environment(\.features) private var features

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacing) {
            Text(dialog.title).font(theme.title())
            Text(dialog.progress).font(theme.body(.semibold))
            ForEach(dialog.consequences, id: \.self) {
                Text($0).font(theme.body()).fixedSize(horizontal: false, vertical: true)
            }
            HStack {
                Spacer()
                Button(ResumeTestingDialog.cancelLabel, role: .cancel, action: cancel)
                    .accessibilityIdentifier("resume-testing:cancel")
                Button(ResumeTestingDialog.confirmLabel, action: confirm)
                    .accessibilityIdentifier("resume-testing:confirm")
            }
        }
        .padding(theme.spacingLarge)
        .frame(minWidth: features.sheetMinimum(460).map { CGFloat($0) })
    }
}
