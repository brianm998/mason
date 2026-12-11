// SPDX-License-Identifier: GPL-3.0-or-later

import MonitorCore
import SwiftUI

extension View {
    /// The SSH key sheet, the owner chat sheet and the session history sheet. Attached once at the
    /// root of the top bar (Mac) and of every phone tab stack, so they open from anywhere.
    func sessionSheets(model: MonitorModel) -> some View {
        self
            .sheet(isPresented: Binding(get: { model.sshKeyProject != nil }, set: { if !$0 { model.closeSSHKeys() } })) {
                SSHKeySheet(model: model)
            }
            .sheet(isPresented: Binding(get: { model.ownerSessionDialog != nil && model.instructions == nil && model.newProject == nil }, set: { if !$0 { model.closeOwnerSession() } })) {
                OwnerSessionSheet(model: model)
            }
            .sheet(isPresented: Binding(get: { model.sessionHistoryOpen }, set: { if !$0 { model.sessionHistoryOpen = false } })) {
                SessionHistoryList(model: model)
            }
    }
}
