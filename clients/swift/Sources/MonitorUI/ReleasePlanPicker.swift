// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import MonitorCore
import SwiftUI

/// The release-plan picker (#1701): tick the tasks a build waits for, choose what happens when
/// they have all landed, and make the plan. A viewer sees it disabled.
struct ReleasePlanPicker: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let state: ReleasePlanState

    var body: some View {
        let canAct = model.canAct
        let ids = Array(Set(model.releasePlanCandidates() + state.selected)).sorted()
        VStack(alignment: .leading, spacing: theme.spacing) {
            Text("Build when these land: \(state.project)").font(theme.title())
            if let p = model.releases?.trains.first(where: { $0.name == state.train })?.plan, let l = ReleasePlans.progressLine(p) {
                Text(l).font(theme.body()).accessibilityIdentifier("release-plan:progress")
            }
            ForEach(Array(state.plans.enumerated()), id: \.offset) { i, l in
                Text(l).font(theme.small()).foregroundStyle(theme.muted).accessibilityIdentifier("release-plan:existing:\(i)")
            }
            ScrollView {
                VStack(alignment: .leading) {
                    ForEach(ids, id: \.self) { t in
                        Toggle("Task \(t)", isOn: Binding(get: { state.selected.contains(t) }, set: { _ in model.toggleReleasePlanTask(t) }))
                            .disabled(!canAct).accessibilityIdentifier("release-plan:task:\(t)")
                    }
                }.frame(maxWidth: .infinity, alignment: .leading)
            }.frame(minHeight: 120, maxHeight: 240)
            Picker("When they land", selection: Binding(get: { state.action }, set: { model.setReleasePlanAction($0) })) {
                ForEach(ReleasePlans.actions, id: \.self) { Text(ReleasePlans.actionLabel($0)).tag($0) }
            }.pickerStyle(.segmented).disabled(!canAct).accessibilityIdentifier("release-plan:action")
            Text(ReleasePlans.completionSentence(state.action)).font(theme.small()).foregroundStyle(theme.muted)
                .accessibilityIdentifier("release-plan:sentence")
            if let e = state.error { Text(e).font(theme.body()).foregroundStyle(theme.attention).accessibilityIdentifier("release-plan:error") }
            if let why = ReleasePlans.disabledReason(canAct: canAct) {
                Text(why).font(theme.small()).foregroundStyle(theme.muted).accessibilityIdentifier("release-plan:why")
            }
            HStack {
                Spacer()
                Button("Cancel") { model.closeReleasePlan() }.keyboardShortcut(.cancelAction)
                    .accessibilityIdentifier("release-plan:cancel")
                Button("Make plan") { model.createReleasePlan() }
                    .disabled(!ReleasePlans.canCreate(state, canAct: canAct))
                    .accessibilityIdentifier("release-plan:create")
            }
        }
        .padding().frame(minWidth: 520)
    }
}

extension View {
    func releasePlanSheet(_ model: MonitorModel) -> some View {
        sheet(isPresented: Binding(get: { model.releasePlan != nil }, set: { if !$0 { model.closeReleasePlan() } })) {
            if let s = model.releasePlan { ReleasePlanPicker(model: model, state: s) }
        }
    }
}

/// "Add to release plan" on a task page: opens the picker with this task ticked.
struct AddToReleasePlanButton: View {
    let model: MonitorModel
    let task: UInt64

    var body: some View {
        if let t = model.releases?.trains.first(where: { $0.setup == .setupConfigured }), !model.project.isEmpty {
            Button("Add to release plan") { model.openReleasePlan(train: t.name, tasks: [task]) }
                .disabled(!model.canAct)
                .help(ReleasePlans.disabledReason(canAct: model.canAct) ?? "")
                .accessibilityIdentifier("release-plan:add:\(task)")
        }
    }
}
