// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import MonitorCore
import SwiftUI

/// The gear on a configured project (#1703). "When": the triggers of a release schedule, which
/// are registration keys, so a change is previewed, confirmed and makes no commit. "How": a link
/// to the Pipeline editor's Release tab, where an edit of `.mason/release.toml` is committed.
struct ReleaseSettingsSheet: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    @State private var t = ReleaseSettings.Triggers()

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacing) {
            Text("Release settings: \(model.project)").font(theme.title())
            section("When it builds", theme: theme) {
                TextField("Train (empty: the only one)", text: $t.train).accessibilityIdentifier("release-settings:train")
                TextField("Nightly at (HH:MM, empty: off)", text: $t.at).accessibilityIdentifier("release-settings:at")
                Toggle("Build when nothing that would ship is in flight", isOn: $t.whenDrained)
                    .accessibilityIdentifier("release-settings:when-drained")
                TextField("Settle (like 10m)", text: $t.settle).accessibilityIdentifier("release-settings:settle")
                TextField("Minimum gap (like 6h)", text: $t.minGap).accessibilityIdentifier("release-settings:min-gap")
                HStack {
                    Button("Preview") { model.previewReleaseTriggers(t) }
                        .disabled(!ReleaseSettings.canSave(t)).accessibilityIdentifier("release-settings:preview")
                    Button("Save") { model.saveReleaseTriggers(t) }
                        .disabled(model.releaseTriggerDiff == nil).accessibilityIdentifier("release-settings:save")
                }
                if let d = model.releaseTriggerDiff {
                    ScrollView { Text(d).font(.system(.caption, design: .monospaced)).frame(maxWidth: .infinity, alignment: .leading) }
                        .frame(maxHeight: 160).accessibilityIdentifier("release-settings:diff")
                }
                if let n = model.releaseTriggerNotice {
                    Text(n).font(theme.body()).accessibilityIdentifier("release-settings:notice")
                }
                Text("Saving changes the project's registration; nothing is committed.").font(theme.small()).foregroundStyle(theme.muted)
            }
            section("How it builds", theme: theme) {
                Text("Tag pattern, version, build number, workflows, assets and private destinations are edited in the Pipeline editor and committed with the project.")
                    .font(theme.body()).foregroundStyle(theme.muted)
                Button("Open the Release tab") { model.openReleaseTab() }.accessibilityIdentifier("release-settings:open-tab")
            }
            HStack {
                Spacer()
                Button("Close") { model.releaseSettingsOpen = false }.accessibilityIdentifier("release-settings:close")
            }
        }
        .padding(theme.spacingLarge).frame(minWidth: 460)
    }
}
