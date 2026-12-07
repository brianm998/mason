// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import MonitorCore
import SwiftUI

/// The Instructions dialog (s1685): the steps a decision-card option needs the owner to run on
/// MASON's machines, one section each, with a chat below for when they turn out to be wrong.
/// The rules are in MonitorCore (`InstructionsState`, `OwnerStepsRules`); this draws them.
struct InstructionsDialog: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    @State private var showPrevious = false
    @State private var confirming = false
    @State private var draft = ""

    private var state: InstructionsState? { model.instructions }

    /// The card as it stands now, to follow a revision.
    private var liveCard: Mason_V1_DecisionCard? {
        guard let s = state else { return nil }
        if let a = model.home?.attention.first(where: { $0.task.id == s.task && $0.hasCard }) { return a.card }
        if let d = model.taskDetail, d.hasCard { return d.card }
        return nil
    }

    private var liveVersion: UInt32 {
        guard let s = state, let c = liveCard, c.options.indices.contains(s.option) else { return 0 }
        return c.options[s.option].stepsVersion
    }

    var body: some View {
        if let s = state {
            VStack(alignment: .leading, spacing: theme.spacing) {
                InstructionsHeader(state: s)
                ScrollView {
                    VStack(alignment: .leading, spacing: theme.spacing) {
                        InstructionsSteps(model: model, state: s, showPrevious: $showPrevious)
                        InstructionsChatArea(model: model, state: s, draft: $draft)
                    }
                }
                if let e = model.instructionsError {
                    Text(e).font(theme.small()).foregroundStyle(theme.attention)
                        .accessibilityIdentifier("instructions-error")
                }
                buttons(s)
            }
            .padding(theme.spacingLarge)
            #if os(macOS)
            .frame(minWidth: 640, minHeight: 600)
            #endif
            .task(id: liveVersion) { if let c = liveCard { model.followInstructions(card: c) } }
            .alert("Answer without doing them?", isPresented: $confirming) {
                Button("Answer without doing them", role: .destructive) { model.answerWithoutSteps() }
                Button("Keep the instructions", role: .cancel) {}
            } message: {
                Text("The agent is told you picked this option and did none of its steps.")
            }
            .accessibilityIdentifier("instructions-dialog")
        }
    }

    private func buttons(_ s: InstructionsState) -> some View {
        HStack(spacing: theme.spacing) {
            Button("Answer without doing them") { confirming = true }
                .accessibilityIdentifier("instructions-without")
            Spacer(minLength: 0)
            if !s.canSend {
                Text("\(s.remaining) to go").font(theme.small()).foregroundStyle(theme.muted)
            }
            Button("Close") { model.closeInstructions() }
                .keyboardShortcut(.cancelAction)
                .accessibilityIdentifier("instructions-close")
            Button("Done: send answer") { model.sendInstructionsAnswer() }
                .disabled(!s.canSend)
                .buttonStyle(.borderedProminent)
                .accessibilityIdentifier("instructions-done")
        }
    }
}

struct InstructionsHeader: View {
    @Environment(\.theme) var theme
    let state: InstructionsState

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacingSmall) {
            Text(state.question).font(theme.title()).fixedSize(horizontal: false, vertical: true)
                .accessibilityIdentifier("instructions-question")
            Text("Your choice: \(state.label)").font(theme.body(.semibold))
                .accessibilityIdentifier("instructions-option")
            if state.revised {
                Text("revised (version \(state.version))").font(theme.small(.semibold))
                    .foregroundStyle(theme.attention)
                    .accessibilityIdentifier("instructions-revised")
            }
        }
    }
}

/// One section per step, and the previous version behind a button after a revision.
struct InstructionsSteps: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let state: InstructionsState
    @Binding var showPrevious: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacing) {
            ForEach(Array(state.steps.enumerated()), id: \.offset) { i, step in
                InstructionStepView(model: model, index: i, step: step, progress: state.progress[i])
            }
            if let p = state.previous {
                Button(showPrevious ? "Hide the previous version" : "Show the previous version (\(p.version))") { showPrevious.toggle() }
                    .buttonStyle(.plain)
                    .font(theme.small(.semibold)).underline()
                    .accessibilityIdentifier("instructions-previous")
                if showPrevious {
                    VStack(alignment: .leading, spacing: theme.spacingSmall) {
                        ForEach(Array(p.steps.enumerated()), id: \.offset) { i, s in
                            Text("\(i + 1). \(OwnerStepsRules.hostName(s.host)): \(OwnerStepsRules.oneLine(s))")
                                .font(theme.mono()).foregroundStyle(theme.muted)
                                .textSelection(.enabled)
                        }
                    }
                }
            }
        }
    }
}

struct InstructionStepView: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let index: Int
    let step: Mason_V1_OwnerStep
    let progress: StepProgress

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacingSmall) {
            HStack(spacing: theme.spacingSmall) {
                Text("Step \(index + 1)").font(theme.body(.semibold))
                Text(OwnerStepsRules.hostName(step.host)).font(theme.small(.semibold))
                    .padding(.horizontal, theme.spacingSmall)
                    .background(Capsule().fill(theme.attentionTint))
                    .overlay(Capsule().stroke(theme.attention, lineWidth: 1))
                    .accessibilityIdentifier("instructions-step:\(index):host")
            }
            if !step.dir.isEmpty {
                Text("in \(step.dir)").font(theme.mono()).foregroundStyle(theme.muted).textSelection(.enabled)
            }
            Text(step.run).font(theme.mono()).textSelection(.enabled)
                .padding(theme.spacingSmall)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(RoundedRectangle(cornerRadius: theme.radius).fill(theme.surface))
            HStack(spacing: theme.spacing) {
                Button("Copy") { (model.copier ?? copyToPasteboard)(step.run) }
                    .accessibilityIdentifier("instructions-step:\(index):copy")
                Button("Copy as one line") { (model.copier ?? copyToPasteboard)(OwnerStepsRules.oneLine(step)) }
                    .accessibilityIdentifier("instructions-step:\(index):copy-line")
            }
            if !step.why.isEmpty {
                Text(step.why).font(theme.small()).foregroundStyle(theme.muted).fixedSize(horizontal: false, vertical: true)
            }
            if !step.expect.isEmpty {
                Text("Expect: \(step.expect)").font(theme.small()).foregroundStyle(theme.muted).fixedSize(horizontal: false, vertical: true)
            }
            HStack(spacing: theme.spacing) {
                toggle("Done", .done)
                toggle("Skipped", .skipped)
                toggle("I changed it", .changed)
            }
            if progress.status == .changed || !progress.note.isEmpty {
                TextField("What did you change?", text: Binding(
                    get: { progress.note },
                    set: { n in model.mutateInstructions { $0.setNote(index, n) } }))
                    .textFieldStyle(.roundedBorder).font(theme.body())
                    .accessibilityIdentifier("instructions-step:\(index):note")
            }
        }
        .padding(theme.spacing)
        .background(RoundedRectangle(cornerRadius: theme.radius).fill(theme.attentionTint.opacity(0.4)))
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("instructions-step:\(index)")
    }

    private func toggle(_ title: String, _ status: StepStatus) -> some View {
        let on = progress.status == status
        return Button { model.mutateInstructions { $0.set(index, status) } } label: {
            HStack(spacing: 4) {
                Image(systemName: on ? "checkmark.square.fill" : "square")
                Text(title)
            }
        }
        .buttonStyle(.plain)
        .accessibilityIdentifier("instructions-step:\(index):\(status.rawValue)")
    }
}

/// The chat under the steps: a plain box until the owner writes (no agent turn is spent on a
/// dialog that is simply followed), then #1623's `ChatView` on the option's steps session.
struct InstructionsChatArea: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let state: InstructionsState
    @Binding var draft: String

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacingSmall) {
            Divider()
            if let id = state.session, model.ownerSessionDialog == id {
                ChatView(model: model).frame(minHeight: 280)
            } else {
                Text("Something wrong or unclear? Ask the agent; it can correct the steps.")
                    .font(theme.small()).foregroundStyle(theme.muted)
                HStack(alignment: .top) {
                    TextField("Write to the agent…", text: $draft, axis: .vertical)
                        .textFieldStyle(.roundedBorder).lineLimit(1...5)
                        .onSubmit(send)
                        .accessibilityIdentifier("instructions-chat-draft")
                    Button("Send", action: send)
                        .disabled(draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                        .accessibilityIdentifier("instructions-chat-send")
                }
            }
        }
    }

    private func send() {
        let t = draft
        draft = ""
        model.writeToStepsChat(t)
    }
}
