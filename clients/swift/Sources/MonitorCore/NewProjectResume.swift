// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

extension MonitorModel {
    /// The open New Project session the wizard should come back to: set when this monitor holds no
    /// wizard state (it was restarted, or the window is new) and the daemon lists a New Project
    /// session as active. Nil when there is nothing to resume.
    public var resumableNewProjectSession: UInt64? {
        guard canStartNewProject, newProject == nil else { return nil }
        return header?.activeSessions.first(where: { $0.kind == "newproject" })?.id
    }

    /// Pick the in-progress New Project up again, if the daemon has one.
    public func resumeNewProjectIfOpen() {
        if let id = resumableNewProjectSession { resumeNewProject(id) }
    }
}
