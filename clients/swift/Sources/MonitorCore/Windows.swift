
/// A menu command (View, Go, Add Project). It acts on the focused window's model, which the app
/// passes in; with no focused window it does nothing and is disabled.
public enum WindowCommand: Equatable, Sendable, CaseIterable {
    case back, forward, home, toggleSidebar, zoomIn, zoomOut, zoomReset, addProject

    @MainActor public func isEnabled(on model: MonitorModel?) -> Bool {
        guard let model else { return false }
        switch self {
        case .back: return model.canGoBack
        case .forward: return model.canGoForward
        case .addProject: return model.canAddProject
        default: return true
        }
    }

    @MainActor public func perform(on model: MonitorModel?) {
        guard let model else { return }
        switch self {
        case .back: model.goBack()
        case .forward: model.goForward()
        case .home: model.goHome()
        case .toggleSidebar: model.toggleSidebar()
        case .zoomIn: model.zoomIn()
        case .zoomOut: model.zoomOut()
        case .zoomReset: model.zoomReset()
        case .addProject: model.openAddProject()
        }
    }
}
