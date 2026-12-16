// SPDX-License-Identifier: GPL-3.0-or-later

import MonitorCore
import SwiftUI
#if os(macOS)
import AppKit
#endif

struct StallReportRow: View {
    @Environment(\.theme) var theme
    let stall: MainThreadStall
    let compact: Bool

    var line: String {
        let time = stall.ended.formatted(date: .omitted, time: .standard)
        return "Last stall: \(time), \(Int(stall.durationMs)) ms"
    }

    var body: some View {
        HStack {
            Text(line).font(theme.body())
            #if os(macOS) && !MASON_APP_STORE
            if !compact, let url = stall.report {
                Button("Show report") {
                    NSWorkspace.shared.activateFileViewerSelecting([url])
                }
            }
            #endif
        }
    }
}
