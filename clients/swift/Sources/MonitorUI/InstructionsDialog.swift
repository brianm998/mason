// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import MonitorCore
import SwiftUI

/// The Instructions dialog (s1685): the steps a decision-card option needs the owner to run on
/// MASON's machines, one section each, with one answer box below.
/// The rules are in MonitorCore (`InstructionsState`, `OwnerStepsRules`); this draws them.
struct InstructionsDialog: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    @State private var showPrevious = false
    @State private var confirming = false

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
                        if !s.steps.isEmpty {
                            InstructionsSteps(model: model, state: s, showPrevious: $showPrevious)
                        }
                        InstructionsChatArea(model: model, state: s)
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
                Text(s.steps.isEmpty ? "The agent is told you picked this option." : "The agent is told you picked this option and did none of its steps.")
            }
            .accessibilityIdentifier("instructions-dialog")
        }
    }

    private func buttons(_ s: InstructionsState) -> some View {
        HStack(spacing: theme.spacing) {
            if !s.steps.isEmpty {
                Button("Answer without doing them") { confirming = true }
                    .accessibilityIdentifier("instructions-without")
            }
            Spacer(minLength: 0)
            if s.remaining > 0 {
                Text("\(s.remaining) to go").font(theme.small()).foregroundStyle(theme.muted)
            }
            Button("Close") { model.closeInstructions() }
                .keyboardShortcut(.cancelAction)
                .accessibilityIdentifier("instructions-close")
            // With a step by hand, that step's chat button is the prominent one.
            if OwnerStepsRules.chatIsProminent(s.steps) {
                send(s).buttonStyle(.bordered)
            } else {
                send(s).buttonStyle(.borderedProminent)
            }
        }
    }

    private func send(_ s: InstructionsState) -> some View {
        Button(s.steps.isEmpty ? "Done" : "Send") { model.sendInstructionsAnswer() }
            .keyboardShortcut(.return, modifiers: .command)
            .disabled(!s.canSend)
            .accessibilityIdentifier("instructions-done")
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
    @Environment(\.motion) private var motion

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacing) {
            ForEach(Array(state.steps.enumerated()), id: \.offset) { i, step in
                InstructionStepView(model: model, index: i, step: step, progress: state.progress[i])
            }
            if let p = state.previous {
                Button(showPrevious ? "Hide the previous version" : "Show the previous version (\(p.version))") { motion.toggle($showPrevious) }
                    .buttonStyle(.plain)
                    .font(theme.small(.semibold)).underline()
                    .accessibilityIdentifier("instructions-previous")
                if showPrevious {
                    VStack(alignment: .leading, spacing: theme.spacingSmall) {
                        ForEach(Array(p.steps.enumerated()), id: \.offset) { i, s in
                            Text("\(i + 1). \(OwnerStepsRules.hostName(s.host)): \(OwnerStepsRules.oneLine(s))")
                                .font(OwnerStepsRules.byHand(s) ? theme.small() : theme.mono()).foregroundStyle(theme.muted)
                                .textSelection(.enabled)
                        }
                    }
                    .transition(.opacity)
                }
            }
        }
        .clipped()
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
            if OwnerStepsRules.byHand(step) {
                Text(step.why).font(theme.body()).textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
                    .accessibilityIdentifier("instructions-step:\(index):by-hand")
            } else {
                CodeBox(model: model, text: step.run, copyId: "instructions-step:\(index):copy")
                HStack(spacing: theme.spacing) {
                    Button("Copy as one line") { (model.copier ?? copyToPasteboard)(OwnerStepsRules.oneLine(step)) }
                        .accessibilityIdentifier("instructions-step:\(index):copy-line")
                }
                if !step.why.isEmpty {
                    Text(step.why).font(theme.small()).foregroundStyle(theme.muted).fixedSize(horizontal: false, vertical: true)
                }
            }
            if !step.expect.isEmpty {
                Text("Expect: \(step.expect)").font(theme.small()).foregroundStyle(theme.muted).fixedSize(horizontal: false, vertical: true)
            }
            if OwnerStepsRules.byHand(step) {
                Button(OwnerStepsRules.chatAboutStep) {
                    model.writeToStepsChat(OwnerStepsRules.chatMessage(index, step))
                }
                .buttonStyle(.borderedProminent)
                .accessibilityIdentifier("instructions-step:\(index):chat")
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

/// The one answer box under the steps: paste what the steps printed, or say what went wrong.
/// Return adds a line; Command-Return (on "Send") sends. The agent judges the text, not the dialog.
struct InstructionsChatArea: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let state: InstructionsState

    var body: some View {
        let lines = state.draft.split(separator: "\n", omittingEmptySubsequences: false).count
        VStack(alignment: .leading, spacing: theme.spacingSmall) {
            Divider()
            ZStack(alignment: .topLeading) {
                TextEditor(text: Binding(
                    get: { state.draft },
                    set: { t in model.mutateInstructions { $0.draft = t } }))
                    .font(theme.body())
                    .scrollContentBackground(.hidden)
                    .accessibilityIdentifier("instructions-chat-draft")
                if state.draft.isEmpty {
                    Text("Paste what the steps printed, or tell the agent what went wrong")
                        .font(theme.body()).foregroundStyle(theme.muted)
                        .padding(.horizontal, 5).padding(.vertical, 8)
                        .allowsHitTesting(false)
                        .accessibilityIdentifier("instructions-chat-placeholder")
                }
            }
            .frame(height: AnswerBoxLayout.height(lines: lines))
            .padding(theme.spacingSmall)
            .background(RoundedRectangle(cornerRadius: theme.radius).stroke(theme.muted.opacity(0.5), lineWidth: 1))
            // Get help: the chat is open from the start; an empty box sends a plain request.
            Button("Get help") {
                model.writeToStepsChat(state.hasText ? state.draft : "Help me with this option")
                model.mutateInstructions { $0.draft = "" }
            }
            .accessibilityIdentifier("instructions-get-help")
        }
    }
}
