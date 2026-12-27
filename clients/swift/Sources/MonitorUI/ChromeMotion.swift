// SPDX-License-Identifier: GPL-3.0-or-later

import MonitorCore
import SwiftUI

/// Task #3775: what a banner bar animates on: which rows there are, in which order. Never what a
/// row says, so a changed text or countdown is immediate.
struct BannerMotionKey: Equatable {
    var ids: [String]

    init(_ rows: [NotificationRow]) { ids = rows.map(\.motionKey) }
    /// The phone's one-line bar: only whether it is there.
    init(phone summary: MonitorModel.PhoneNotificationSummary) { ids = summary.isEmpty ? [] : ["phone-bar"] }
}

/// Decides, change by change, whether a banner arriving or leaving animates.
final class BannerMotionMemory {
    private struct Seen: Equatable {
        var key: BannerMotionKey
        var project: String
        var epoch: UInt64
    }

    private var seen: Seen?
    private var last: Animation?

    /// The animation of the step to `key`; nil changes at once, as for the first view, another
    /// project and the first view after a reconnect. Asking again gives the same answer.
    func step(_ key: BannerMotionKey, project: String, epoch: UInt64, motion: Motion) -> Animation? {
        let new = Seen(key: key, project: project, epoch: epoch)
        if new == seen { return last }
        if let old = seen, old.project == project, old.epoch == epoch, old.key != key {
            last = motion.normal
        } else {
            last = nil
        }
        seen = new
        return last
    }
}

/// Animates the view, and what it pushes down, when the banner key changes.
private struct BannerMotion: ViewModifier {
    @Environment(\.motion) private var motion
    @State private var memory = BannerMotionMemory()
    let model: MonitorModel
    let key: () -> BannerMotionKey

    func body(content: Content) -> some View {
        let now = key()
        let animation = memory.step(now, project: model.project, epoch: model.bannerEpoch, motion: motion)
        return content.animation(animation, value: now)
    }
}

extension View {
    /// For the stack that holds a banner bar and what lies under it. `key` is read inside the
    /// modifier, so only the modifier follows the rows.
    func bannerMotion(_ model: MonitorModel, key: @escaping () -> BannerMotionKey) -> some View {
        modifier(BannerMotion(model: model, key: key))
    }
}

extension AnyTransition {
    /// A banner: from the top edge, with a fade.
    static var banner: AnyTransition { .move(edge: .top).combined(with: .opacity) }
    /// The left panel and its handle: from the leading edge, with a fade.
    static var sidebar: AnyTransition { .move(edge: .leading).combined(with: .opacity) }
}
