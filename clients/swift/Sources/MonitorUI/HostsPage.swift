// SPDX-License-Identifier: GPL-3.0-or-later

import MonitorCore
import SwiftUI

/// What Home and the Hosts page both show, in this order: the node accept toggle and the nodes,
/// the machines, then the CPU and Disk row. One view, so the two never drift apart (#3056).
struct HostsContent: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    var compact = false

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacing) {
            // Read in views of their own, so the polling does not redraw this page.
            NodeAcceptToggle(model: model)
            NodesPoller(model: model)
            NodesSection(model: model)
            HostsSection(model: model, compact: compact)
            CpuDiskRow(stacked: compact, spacing: theme.spacingLarge) {
                CpuSection(model: model, cpu: model.cpu, open: { model.go(.section("cpu")) })
                DiskSection(model: model, disk: model.disk, open: { model.go(.section("disk")) })
            }
        }
    }
}

/// `mason://hosts`.
struct HostsPage: View {
    @Environment(\.theme) var theme
    let model: MonitorModel

    var body: some View {
        RestoringScroll(model: model, ready: true) {
            VStack(alignment: .leading, spacing: theme.spacing) {
                Text("Hosts").font(theme.title())
                HostsContent(model: model)
            }
            .padding(theme.spacingLarge)
        }
        .accessibilityIdentifier("hosts-page")
    }
}
