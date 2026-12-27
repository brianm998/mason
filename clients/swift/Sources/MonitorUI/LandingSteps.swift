// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import MonitorCore
import SwiftUI

func stepStyleColor(_ s: StepStyle, _ theme: Theme) -> Color {
    switch s {
    case .stuck: return theme.attention
    case .warn: return theme.slow
    case .normal: return theme.text
    }
}

/// The landing step strip of one live batch (#2660): done steps with a check, the current one
/// highlighted with its progress, pending ones dimmed, a stuck one in the alert colour. Draws
/// nothing for a batch without `steps` (an older daemon).
struct LandingStepStripView: View {
    @Environment(\.theme) private var theme
    @Environment(\.motion) private var motion
    /// The one highlight behind the current chip (#3771) moves in this namespace.
    @Namespace private var highlight
    @State private var chipMotion = LandingMotionMemory<[LandingStripChipKey]>()
    @State private var progressMotion = LandingMotionMemory<Double?>()
    let batch: Mason_V1_BatchLine
    var nowMs: UInt64 = UInt64(Date().timeIntervalSince1970 * 1000)
    /// A phone page: the current step with "step i of N", the whole list behind a disclosure.
    var compact = false
    /// The connection the batch came over; its first view after a reconnect does not animate.
    var epoch: UInt64 = 0

    var body: some View {
        if let m = LandingStepStrip.model(batch, nowMs: nowMs) {
            VStack(alignment: .leading, spacing: theme.spacingSmall) {
                if compact {
                    narrow(m)
                    DisclosureGroup("All steps") {
                        VStack(alignment: .leading, spacing: 2) {
                            ForEach(m.chips, id: \.id) { chip($0, m) }
                        }
                        .modifier(highlighted(m))
                        .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .font(theme.small())
                } else {
                    ViewThatFits(in: .horizontal) {
                        HStack(spacing: theme.spacing) {
                            ForEach(m.chips, id: \.id) { chip($0, m) }
                        }
                        .modifier(highlighted(m))
                        .fixedSize(horizontal: true, vertical: false)
                        narrow(m)
                    }
                }
                current(m)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            // Another batch is a new strip: nothing moves over from the last one.
            .id(batch.id)
            .accessibilityElement(children: .contain)
            .accessibilityIdentifier("landing-step-strip:\(batch.id)")
        }
    }

    private func narrow(_ m: StepStripModel) -> some View {
        let t = [m.narrowText, m.currentName].compactMap { $0 }.joined(separator: " · ")
        return Text(t).font(theme.small(.semibold)).foregroundStyle(stepStyleColor(m.style, theme))
            .accessibilityIdentifier("landing-step-narrow:\(batch.id)")
    }

    /// The highlight behind the row or list of chips, and the animation of a step. On the chips
    /// only, so the choice between the wide and the narrow form is not animated.
    private func highlighted(_ m: StepStripModel) -> LandingStripHighlight {
        let key = m.chips.map(LandingStripChipKey.init)
        let animation = chipMotion.step(key, batch: batch.id, epoch: epoch) { _ in motion.move(count: key.count) }
        return LandingStripHighlight(chip: LandingStripHighlight.chip(m), namespace: highlight,
                                     animation: animation, key: key)
    }

    private func chip(_ c: StepChip, _ m: StepStripModel) -> some View {
        let color: Color = c.stuck ? theme.attention : (c.state == .failed ? theme.attention : theme.text)
        return HStack(spacing: 3) {
            switch c.state {
            case .done: Image(systemName: "checkmark").foregroundStyle(theme.ok)
            case .failed: Image(systemName: "xmark").foregroundStyle(theme.attention)
            default: EmptyView()
            }
            Text(c.name).font(theme.small(c.state == .current ? .semibold : .regular))
            if let r = c.round {
                Text(r).font(theme.small()).foregroundStyle(theme.muted)
                    .padding(.horizontal, 3)
                    .background(Capsule().fill(theme.border.opacity(0.4)))
            }
        }
        .foregroundStyle(color)
        .opacity(c.state == .pending ? 0.5 : 1)
        .padding(.horizontal, c.state == .current || c.stuck ? 4 : 0)
        .matchedGeometryEffect(id: c.id, in: highlight)
        // A stuck step that is not the current one keeps its own alert background.
        .background {
            if c.stuck && c.id != LandingStripHighlight.chip(m)?.id {
                RoundedRectangle(cornerRadius: 4).fill(theme.attention.opacity(0.18))
            }
        }
        .accessibilityIdentifier("landing-step:\(c.id)")
    }

    @ViewBuilder private func current(_ m: StepStripModel) -> some View {
        if let p = m.progressText {
            HStack(spacing: theme.spacing) {
                if let f = m.progressFraction {
                    ProgressView(value: f).frame(maxWidth: 120)
                        .animation(progressMotion.step(f, batch: batch.id, epoch: epoch) { _ in motion.normal }, value: f)
                }
                Text(p).font(theme.small()).foregroundStyle(theme.muted)
            }
            .accessibilityIdentifier("landing-step-progress:\(batch.id)")
        }
        ForEach(Array(m.lines.enumerated()), id: \.offset) { _, l in
            Text(l.text).font(theme.small())
                .foregroundStyle(l.style == .normal ? theme.muted : stepStyleColor(l.style, theme))
                .fixedSize(horizontal: false, vertical: true)
        }
    }
}
