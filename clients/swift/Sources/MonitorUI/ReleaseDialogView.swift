// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import MonitorCore
import SwiftUI

/// The Release now dialog (#1701): what will ship, the Version field with the daemon's verdict,
/// the read-only build number, who misses the build, Dry run and Build. A viewer sees it all
/// disabled. Opened by `MonitorModel.openReleaseDialog`.
struct ReleaseDialogView: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let state: ReleaseDialogState

    var body: some View {
        let canAct = model.canAct
        VStack(alignment: .leading, spacing: theme.spacing) {
            Text("Release now: \(state.project)").font(theme.title())
            Text(ReleaseDialog.landedLine("the last build", ids: state.accounting?.sinceBuild ?? [], count: state.accounting?.sinceBuildCount ?? Int(state.counts.sinceBuild)))
                .font(theme.body()).accessibilityIdentifier("release-dialog:since-build")
            Text(ReleaseDialog.landedLine("the last public release", ids: state.accounting?.sincePublic ?? [], count: state.accounting?.sincePublicCount ?? Int(state.counts.sincePublic)))
                .font(theme.body()).accessibilityIdentifier("release-dialog:since-public")
            HStack {
                Text("Version").font(theme.body(.semibold))
                TextField("Version", text: Binding(get: { state.version }, set: { model.setReleaseVersion($0) }))
                    .textFieldStyle(.roundedBorder).disabled(!canAct)
                    .accessibilityIdentifier("release-dialog:version")
            }
            if let line = ReleaseDialog.refusalLine(state) {
                Text(line).font(theme.small()).foregroundStyle(theme.attention)
                    .accessibilityIdentifier("release-dialog:refusal")
            }
            Text("Build \(state.build)").font(theme.body()).foregroundStyle(theme.muted)
                .accessibilityIdentifier("release-dialog:build")
            if let miss = ReleaseDialog.missLine(state) {
                Text(miss).font(theme.body()).accessibilityIdentifier("release-dialog:miss")
            }
            Text(ReleaseDialog.sentence(destinations: [])).font(theme.small()).foregroundStyle(theme.muted)
                .accessibilityIdentifier("release-dialog:sentence")
            if state.confirmEmpty {
                Text(ReleaseDialog.emptyConfirm).font(theme.body(.semibold)).foregroundStyle(theme.attention)
                    .accessibilityIdentifier("release-dialog:empty")
            }
            if let e = state.error {
                Text(e).font(theme.body()).foregroundStyle(theme.attention).accessibilityIdentifier("release-dialog:error")
            }
            if let r = state.report {
                Text(r).font(.system(.caption, design: .monospaced)).textSelection(.enabled)
                    .accessibilityIdentifier("release-dialog:report")
            }
            if let why = ReleaseDialog.disabledReason(canAct: canAct) {
                Text(why).font(theme.small()).foregroundStyle(theme.muted).accessibilityIdentifier("release-dialog:why")
            }
            HStack {
                Spacer()
                Button("Cancel") { model.closeReleaseDialog() }.keyboardShortcut(.cancelAction)
                    .accessibilityIdentifier("release-dialog:cancel")
                Button("Dry run") { model.dryRunRelease() }
                    .disabled(!ReleaseDialog.canBuild(state, canAct: canAct))
                    .accessibilityIdentifier("release-dialog:dry-run")
                Button(state.confirmEmpty ? "Build anyway" : "Build") { model.buildRelease() }
                    .disabled(!ReleaseDialog.canBuild(state, canAct: canAct))
                    .accessibilityIdentifier("release-dialog:build-button")
            }
        }
        .padding().frame(minWidth: 520)
        .task(id: state.version) {
            try? await Task.sleep(nanoseconds: 300_000_000)
            if !Task.isCancelled { model.checkReleaseVersion() }
        }
    }
}

extension View {
    /// The Release now dialog as a sheet over `model.releaseDialog`.
    func releaseDialogSheet(_ model: MonitorModel) -> some View {
        sheet(isPresented: Binding(get: { model.releaseDialog != nil }, set: { if !$0 { model.closeReleaseDialog() } })) {
            if let s = model.releaseDialog { ReleaseDialogView(model: model, state: s) }
        }
    }
}
