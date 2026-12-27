// SPDX-License-Identifier: GPL-3.0-or-later

import MasonTokens
import MonitorCore
import SwiftUI

/// The iPad root: the top bar above a `NavigationSplitView` whose sidebar is the desktop
/// sidebar and whose detail is the full page at the computed text scale. Landscape keeps the
/// sidebar in view; portrait overlays it and hides it after a selection. Back and forward
/// stay on the model's history (through the top bar), so there is one back stack.
public struct PadRootView: View {
    let model: MonitorModel
    @Environment(\.colorScheme) private var scheme
    @State private var visibility: NavigationSplitViewVisibility = .all
    @State private var windowHeight: CGFloat = 800
    @State private var size = CGSize(width: 1180, height: 820)

    public init(model: MonitorModel) { self.model = model }

    public var body: some View {
        let theme = Theme(dark: scheme == .dark, scale: model.textScale)
        Group {
            if model.header == nil { StartView(model: model) } else { split }
        }
        .rootDialogs(model)
        .environment(\.theme, theme)
        .environment(\.features, .iPad)
        .foregroundStyle(theme.text)
        .background(theme.background)
        .onOpenURL { model.open(url: $0) }
        .onAppear { SharedTick.shared.model = model }
    }

    /// Hidden buttons carrying the shortcuts, so the ⌘-hold overlay lists them. ⌘[ and ⌘] live on
    /// the top bar's own back and forward buttons; Esc closes sheets (their cancel action) and
    /// cancels a providers drag (`onKeyPress` there).
    private var shortcuts: some View {
        ZStack {
            Button("Search") {
                if visibility == .detailOnly { visibility = .all }
                model.searchFocusTick += 1
            }
            .keyboardShortcut("f", modifiers: .command)
            ForEach(Array(KeyboardCommands.sidebarPages.enumerated()), id: \.offset) { i, p in
                Button(p.title) { model.go(p.page) }
                    .keyboardShortcut(KeyEquivalent(Character(String(i + 1))), modifiers: .command)
            }
        }
        .frame(width: 0, height: 0).opacity(0).accessibilityHidden(true)
    }

    private var portrait: Bool { PadLayout.hidesSidebarOnSelection(width: size.width, height: size.height) }

    private var split: some View {
        let column = PadLayout.sidebarColumn(
            desired: model.panelWidth(scale: model.textScale), available: size.width, scale: model.textScale)
        return VStack(spacing: 0) {
            TopBar(model: model)
            Divider()
            VStack(spacing: 0) {
                BannersView(model: model, windowHeight: windowHeight)
                NavigationSplitView(columnVisibility: $visibility) {
                    SidebarPane(model: model, width: nil)
                        .navigationSplitViewColumnWidth(
                            min: CGFloat(MasonTokens.sizeSidebarWidthMin) * CGFloat(MonitorModel.sidebarFactor(scale: model.textScale)),
                            ideal: CGFloat(column), max: CGFloat(max(column, 1)))
                } detail: {
                    NavigationStack {
                        MainPane(model: model)
                            .toolbar {
                                if portrait {
                                    ToolbarItem(placement: .navigation) {
                                        Button {
                                            visibility = visibility == .detailOnly ? .all : .detailOnly
                                        } label: { Image(systemName: "sidebar.left") }
                                            .accessibilityLabel("Sidebar")
                                    }
                                }
                            }
                    }
                }
                .navigationSplitViewStyle(.balanced)
            }
            .bannerMotion(model) { BannerMotionKey(model.notificationRows()) }
        }
        .background(shortcuts)
        .onGeometryChange(for: CGSize.self) { $0.size } action: { size = $0; windowHeight = $0.height }
        .onChange(of: size, initial: true) { _, s in
            visibility = PadLayout.sidebarShownByDefault(width: s.width, height: s.height) ? .all : .detailOnly
        }
        .onChange(of: model.history.visit) { _, _ in
            if PadLayout.hidesSidebarOnSelection(width: size.width, height: size.height) { visibility = .detailOnly }
        }
    }
}
