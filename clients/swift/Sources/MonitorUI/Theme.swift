// SPDX-License-Identifier: GPL-3.0-or-later

import MasonTokens
import MonitorCore
import SwiftUI

extension Color {
    /// `#RRGGBB`.
    init(hex: String) {
        var v: UInt64 = 0
        Scanner(string: hex.trimmingCharacters(in: CharacterSet(charactersIn: "#"))).scanHexInt64(&v)
        self.init(
            red: Double((v >> 16) & 0xFF) / 255,
            green: Double((v >> 8) & 0xFF) / 255,
            blue: Double(v & 0xFF) / 255
        )
    }
}

/// Colours and sizes from the one token file (`clients/tokens.toml`), light or
/// dark, and text sized by the user's scale. Text reflows with the scale: it
/// is real text at a larger size, never a zoomed picture.
public struct Theme {
    public var dark: Bool
    public var scale: Double

    public init(dark: Bool, scale: Double) {
        self.dark = dark
        self.scale = scale
    }

    private func c(_ light: String, _ dark: String) -> Color { Color(hex: self.dark ? dark : light) }
    func pick(_ light: String, _ dark: String) -> String { self.dark ? dark : light }

    public var background: Color { c(MasonTokens.colorLightBackground, MasonTokens.colorDarkBackground) }
    public var surface: Color { c(MasonTokens.colorLightSurface, MasonTokens.colorDarkSurface) }
    public var text: Color { c(MasonTokens.colorLightText, MasonTokens.colorDarkText) }
    public var muted: Color { c(MasonTokens.colorLightTextMuted, MasonTokens.colorDarkTextMuted) }
    public var accent: Color { c(MasonTokens.colorLightAccent, MasonTokens.colorDarkAccent) }
    /// A link: a task or issue reference that opens a page. Not the accent, which also tints selected rows.
    public var link: Color { c(MasonTokens.colorLightLink, MasonTokens.colorDarkLink) }
    public var attention: Color { c(MasonTokens.colorLightAttention, MasonTokens.colorDarkAttention) }
    public var attentionTint: Color { c(MasonTokens.colorLightAttentionTint, MasonTokens.colorDarkAttentionTint) }
    /// The priority's colour: urgent the attention colour, high the warm one, low the muted one, else the text colour.
    public func priorityColor(_ p: String) -> Color {
        switch p {
        case "urgent": return attention
        case "high": return slow
        case "low": return muted
        default: return text
        }
    }
    public var slow: Color { c(MasonTokens.colorLightSlow, MasonTokens.colorDarkSlow) }
    public var ok: Color { c(MasonTokens.colorLightOk, MasonTokens.colorDarkOk) }
    public var projectOk: Color { c(MasonTokens.colorLightProjectOk, MasonTokens.colorDarkProjectOk) }
    public var projectWarn: Color { c(MasonTokens.colorLightProjectWarn, MasonTokens.colorDarkProjectWarn) }
    public var projectError: Color { c(MasonTokens.colorLightProjectError, MasonTokens.colorDarkProjectError) }
    public var projectInactive: Color { c(MasonTokens.colorLightProjectInactive, MasonTokens.colorDarkProjectInactive) }
    public var ciGreen: Color { c(MasonTokens.colorLightCiGreen, MasonTokens.colorDarkCiGreen) }
    public var ciRunning: Color { c(MasonTokens.colorLightCiRunning, MasonTokens.colorDarkCiRunning) }
    public var ciRed: Color { c(MasonTokens.colorLightCiRed, MasonTokens.colorDarkCiRed) }
    public var ciMuted: Color { c(MasonTokens.colorLightCiMuted, MasonTokens.colorDarkCiMuted) }
    public var ciRedBackground: Color { c(MasonTokens.colorLightCiRedBackground, MasonTokens.colorDarkCiRedBackground) }
    public func ciDot(_ t: CiCardTone) -> Color {
        switch t {
        case .green: return ciGreen
        case .running, .rerunning: return ciRunning
        case .red: return ciRed
        case .warn: return slow
        case .unknown, .none: return ciMuted
        }
    }
    public var border: Color { c(MasonTokens.colorLightBorder, MasonTokens.colorDarkBorder) }

    /// A CPU share's colour by `CpuRow.color`: "1"..."10" for tasks, or "masond", "monitor", "sccache", "other".
    public func cpu(_ key: String) -> Color {
        switch key {
        case "1": return c(MasonTokens.colorLightCpu1, MasonTokens.colorDarkCpu1)
        case "2": return c(MasonTokens.colorLightCpu2, MasonTokens.colorDarkCpu2)
        case "3": return c(MasonTokens.colorLightCpu3, MasonTokens.colorDarkCpu3)
        case "4": return c(MasonTokens.colorLightCpu4, MasonTokens.colorDarkCpu4)
        case "5": return c(MasonTokens.colorLightCpu5, MasonTokens.colorDarkCpu5)
        case "6": return c(MasonTokens.colorLightCpu6, MasonTokens.colorDarkCpu6)
        case "7": return c(MasonTokens.colorLightCpu7, MasonTokens.colorDarkCpu7)
        case "8": return c(MasonTokens.colorLightCpu8, MasonTokens.colorDarkCpu8)
        case "9": return c(MasonTokens.colorLightCpu9, MasonTokens.colorDarkCpu9)
        case "10": return c(MasonTokens.colorLightCpu10, MasonTokens.colorDarkCpu10)
        case "masond": return c(MasonTokens.colorLightCpuMasond, MasonTokens.colorDarkCpuMasond)
        case "monitor": return c(MasonTokens.colorLightCpuMonitor, MasonTokens.colorDarkCpuMonitor)
        case "sccache": return c(MasonTokens.colorLightCpuSccache, MasonTokens.colorDarkCpuSccache)
        default: return c(MasonTokens.colorLightCpuOther, MasonTokens.colorDarkCpuOther)
        }
    }
    public var cpuIdle: Color { c(MasonTokens.colorLightCpuIdle, MasonTokens.colorDarkCpuIdle) }

    /// The Timeline page's colour for a state (#2621); an unknown state draws as Deferred, the quietest.
    public func stateColor(_ state: String) -> Color {
        switch state {
        case "queued": return c(MasonTokens.colorLightStateQueued, MasonTokens.colorDarkStateQueued)
        case "exploring": return c(MasonTokens.colorLightStateExploring, MasonTokens.colorDarkStateExploring)
        case "developing": return c(MasonTokens.colorLightStateDeveloping, MasonTokens.colorDarkStateDeveloping)
        case "testing": return c(MasonTokens.colorLightStateTesting, MasonTokens.colorDarkStateTesting)
        case "review": return c(MasonTokens.colorLightStateReview, MasonTokens.colorDarkStateReview)
        case "landing": return c(MasonTokens.colorLightStateLanding, MasonTokens.colorDarkStateLanding)
        case "needs_attention": return c(MasonTokens.colorLightStateNeedsAttention, MasonTokens.colorDarkStateNeedsAttention)
        case "failed": return c(MasonTokens.colorLightStateFailed, MasonTokens.colorDarkStateFailed)
        case "proposed": return c(MasonTokens.colorLightStateProposed, MasonTokens.colorDarkStateProposed)
        default: return c(MasonTokens.colorLightStateDeferred, MasonTokens.colorDarkStateDeferred)
        }
    }

    private func s(_ n: Int) -> CGFloat { CGFloat(Double(n) * scale) }
    public var tileMinWidth: CGFloat { s(MasonTokens.sizeTileMinWidth) }
    public var tileHeight: CGFloat { s(MasonTokens.sizeTileHeight) }
    public var spacing: CGFloat { s(MasonTokens.sizeSpacing) }
    public var spacingSmall: CGFloat { s(MasonTokens.sizeSpacingSmall) }
    public var spacingLarge: CGFloat { s(MasonTokens.sizeSpacingLarge) }
    public var radius: CGFloat { CGFloat(MasonTokens.sizeCornerRadius) }
    public var cell: CGFloat { s(MasonTokens.sizeProgressCell) }
    public var mascotBannerIcon: CGFloat { s(MasonTokens.sizeMascotBannerIcon) }
    public var illustration: CGFloat { s(MasonTokens.sizeMascotIllustration) }
    public var mascotIconSmall: CGFloat { s(MasonTokens.sizeMascotIconSmall) }
    public var mascotIcon: CGFloat { s(MasonTokens.sizeMascotIcon) }

    public func body(_ weight: Font.Weight = .regular) -> Font { .system(size: s(MasonTokens.sizeTextBody), weight: weight) }
    public func small(_ weight: Font.Weight = .regular) -> Font { .system(size: s(MasonTokens.sizeTextSmall), weight: weight) }
    public func title(_ weight: Font.Weight = .semibold) -> Font { .system(size: s(MasonTokens.sizeTextTitle), weight: weight) }
    public func count() -> Font { .system(size: s(MasonTokens.sizeTextCount), weight: .semibold, design: .rounded) }
    /// The large pairing code (`text_display`).
    public func display() -> Font { .system(size: s(MasonTokens.sizeTextDisplay), weight: .bold, design: .monospaced) }
    public func mono() -> Font { .system(size: s(MasonTokens.sizeTextSmall), design: .monospaced) }
}

private struct ThemeKey: EnvironmentKey {
    static let defaultValue = Theme(dark: false, scale: 1)
}

private struct FeaturesKey: EnvironmentKey {
    static let defaultValue = PlatformFeatures.mac
}

extension EnvironmentValues {
    /// What this platform offers (the Mac: everything; the iPad: no agent sessions, no graph editing).
    var features: PlatformFeatures {
        get { self[FeaturesKey.self] }
        set { self[FeaturesKey.self] = newValue }
    }
    var theme: Theme {
        get { self[ThemeKey.self] }
        set { self[ThemeKey.self] = newValue }
    }
}

/// A hit area of at least 44 pt on touch screens, made with padding around the drawing (the
/// drawing keeps its size). On the Mac it changes nothing.
struct TouchTarget: ViewModifier {
    func body(content: Content) -> some View {
        #if canImport(AppKit)
        content
        #else
        content
            .frame(minWidth: CGFloat(PlatformFeatures.minTouchTarget), minHeight: CGFloat(PlatformFeatures.minTouchTarget))
            .contentShape(Rectangle())
        #endif
    }
}

extension View {
    func touchTarget() -> some View { modifier(TouchTarget()) }

    /// A bordered button tall enough to touch: the large control size on touch screens, where the
    /// button itself (not padding around it) takes the tap. On the Mac it changes nothing.
    @ViewBuilder func touchControl() -> some View {
        #if canImport(AppKit)
        self
        #else
        controlSize(.large)
        #endif
    }
}

/// The tooltip on the Mac (hover); on a touch screen the same words come from a long press, and
/// where a pointer is present (an iPad with a trackpad) from hovering, in a popover.
struct Hint: ViewModifier {
    let text: String
    #if !canImport(AppKit)
    @State private var hovering = false
    @State private var shown = false
    #endif

    func body(content: Content) -> some View {
        #if canImport(AppKit)
        content.help(text)
        #else
        content
            .onHover { over in
                hovering = over
                if over {
                    Task { @MainActor in
                        try? await Task.sleep(nanoseconds: 600_000_000)
                        if hovering { shown = true }
                    }
                } else {
                    shown = false
                }
            }
            .popover(isPresented: $shown) { Text(text).padding(8).presentationCompactAdaptation(.popover) }
            .contextMenu { Button(text) {} }
        #endif
    }
}

extension View {
    func hint(_ text: String) -> some View { modifier(Hint(text: text)) }
}
