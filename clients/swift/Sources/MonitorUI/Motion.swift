// SPDX-License-Identifier: GPL-3.0-or-later

import MasonTokens
import SwiftUI

/// The one place for the curves and durations of transitions, and the one switch. Motion is off
/// unless an app turns it on with `.motionEnabled()`: animated state does not always advance in
/// the unattended test windows (decision 1842), so a hosted view changes at once.
public struct Motion: Equatable, Sendable {
    /// An app asked for motion.
    public var enabled: Bool
    /// The system's Reduce Motion is on.
    public var reduced: Bool

    public init(enabled: Bool = false, reduced: Bool = false) {
        self.enabled = enabled
        self.reduced = reduced
    }

    /// A change of state in place (a hover, a highlight).
    public var fast: Animation? { curve(MasonTokens.motionFast) }
    /// Something appearing, leaving or changing size.
    public var normal: Animation? { curve(MasonTokens.motionNormal) }
    /// Items changing place.
    public var move: Animation? { curve(MasonTokens.motionMove) }

    /// More items than this changing place at once move without animation.
    public static let moveLimit = 150

    /// `move`, or nil when `count` items changing place are too many to animate.
    public func move(count: Int) -> Animation? { count > Self.moveLimit ? nil : move }

    /// Runs `body` once: inside `withAnimation` when there is an animation, else as it is.
    public func run<Result>(_ animation: Animation?, _ body: () throws -> Result) rethrows -> Result {
        guard let animation else { return try body() }
        return try withAnimation(animation, body)
    }

    /// Nil (the change happens at once) when motion is off or reduced.
    private func curve(_ milliseconds: Int) -> Animation? {
        guard enabled, !reduced else { return nil }
        return .easeInOut(duration: Double(milliseconds) / 1000)
    }
}

private struct MotionKey: EnvironmentKey {
    static let defaultValue = Motion()
}

extension EnvironmentValues {
    /// Off by default; see `Motion`.
    public var motion: Motion {
        get { self[MotionKey.self] }
        set { self[MotionKey.self] = newValue }
    }
}

private struct MotionEnabled: ViewModifier {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func body(content: Content) -> some View {
        content.environment(\.motion, Motion(enabled: true, reduced: reduceMotion))
    }
}

extension View {
    /// Turns motion on below this view, honouring Reduce Motion. For the apps' window roots only:
    /// not inside `RootView` or `PhoneRootView`, which tests host directly.
    public func motionEnabled() -> some View { modifier(MotionEnabled()) }
}
