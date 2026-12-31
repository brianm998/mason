// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import MasonTokens
import MonitorCore
import SwiftUI

extension View {
    /// The Make fixes sheet of a project card (task 3293).
    func problemSheet(_ model: MonitorModel) -> some View {
        sheet(isPresented: Binding(get: { model.problemSheet != nil }, set: { if !$0 { model.closeProblemSheet() } })) {
            MakeFixesSheet(model: model)
        }
    }
}

/// The plan of an agent's proposal, its evidence and links, and the options as choices. With
/// `answer` set the options can be chosen; without it the card is only read (the diagnosis page).
struct ProblemCardBody: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let card: ProblemCardContent
    let answer: ((ProblemOption, String?) -> Void)?
    var busy = false

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacing) {
            Text(card.ask).font(theme.title()).textSelection(.enabled)
                .accessibilityIdentifier("problem-card:ask")
            if !card.why.isEmpty {
                Text(card.why).font(theme.body()).textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .accessibilityIdentifier("problem-card:why")
            }
            if !card.evidence.isEmpty {
                VStack(alignment: .leading, spacing: 2) {
                    ForEach(Array(card.evidence.enumerated()), id: \.offset) { _, l in
                        Text(l).font(theme.small()).foregroundStyle(theme.muted).textSelection(.enabled)
                    }
                }
                .accessibilityIdentifier("problem-card:evidence")
            }
            ForEach(Array(card.links.enumerated()), id: \.offset) { _, l in
                if let u = URL(string: l), u.scheme != nil {
                    Link(l, destination: u).font(theme.small())
                } else {
                    Text(l).font(theme.small()).foregroundStyle(theme.muted)
                }
            }
            ForEach(card.options) { o in option(o) }
        }
    }

    @ViewBuilder
    private func option(_ o: ProblemOption) -> some View {
        VStack(alignment: .leading, spacing: theme.spacingSmall) {
            if let fix = o.fix {
                fixOption(o, fix)
            } else if let answer {
                Button { answer(o, nil) } label: { optionLabel(o) }
                    .buttonStyle(.bordered)
                    .disabled(busy)
                    .accessibilityIdentifier("problem-card:option:\(o.index)")
            } else {
                optionLabel(o)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(theme.spacingSmall)
        .background(RoundedRectangle(cornerRadius: theme.radius).fill(theme.surface))
        .overlay(RoundedRectangle(cornerRadius: theme.radius).stroke(o.recommended ? theme.accent : theme.border))
    }

    private func optionLabel(_ o: ProblemOption) -> some View {
        HStack(spacing: theme.spacingSmall) {
            Text(o.label).font(theme.body(.semibold)).multilineTextAlignment(.leading)
            if o.recommended { Text("Recommended").font(theme.small()).foregroundStyle(theme.accent) }
        }
    }

    /// A code change: its parts, then the three ways to carry it out.
    @ViewBuilder
    private func fixOption(_ o: ProblemOption, _ fix: ProblemFix) -> some View {
        optionLabel(o)
        ForEach(Array(fix.parts.enumerated()), id: \.offset) { i, p in
            VStack(alignment: .leading, spacing: 2) {
                Text("Part \(i + 1): \(p.title)").font(theme.small(.semibold))
                if !p.plan.isEmpty { Text(p.plan).font(theme.small()).foregroundStyle(theme.muted) }
                if !p.files.isEmpty { Text(p.files.joined(separator: ", ")).font(theme.small()).foregroundStyle(theme.muted) }
            }
            .accessibilityIdentifier("problem-card:part:\(o.index):\(i)")
        }
        if let answer {
            ForEach(card.routeChoices(for: fix)) { r in
                HStack(alignment: .firstTextBaseline, spacing: theme.spacing) {
                    Button { answer(o, r.route) } label: {
                        VStack(alignment: .leading, spacing: 1) {
                            Text(r.title).font(theme.body(.semibold))
                            if !r.note.isEmpty { Text(r.note).font(theme.small()).foregroundStyle(theme.muted) }
                        }
                    }
                    .buttonStyle(.bordered)
                    .disabled(busy)
                    .accessibilityIdentifier("problem-card:route:\(o.index):\(r.route)")
                    if r.recommended {
                        VStack(alignment: .leading, spacing: 1) {
                            Text("Recommended").font(theme.small(.semibold)).foregroundStyle(theme.accent)
                            if !fix.routeWhy.isEmpty { Text(fix.routeWhy).font(theme.small()).foregroundStyle(theme.muted) }
                        }
                    }
                }
            }
        }
    }
}

/// Make fixes: the proposal of the diagnosis, the choices, and a way into its session.
struct MakeFixesSheet: View {
    @Environment(\.theme) var theme
    @Environment(\.features) private var features
    let model: MonitorModel

    var body: some View {
        let s = model.problemSheet
        let view = model.diagnosisView.flatMap { v in v.id == String(s?.diagnosis ?? 0) ? v : nil }
        VStack(alignment: .leading, spacing: theme.spacing) {
            HStack {
                Text("Make fixes").font(theme.title())
                Spacer()
                if let s, s.diagnosis != 0 {
                    Button("Open session") {
                        model.closeProblemSheet()
                        model.go(.diagnosis(String(s.diagnosis)))
                    }
                    .accessibilityIdentifier("problem-sheet:open-session")
                }
                Button("Close") { model.closeProblemSheet() }
                    .keyboardShortcut(.cancelAction)
                    .accessibilityIdentifier("problem-sheet:close")
            }
            ScrollView {
                if let s, let card = view.flatMap({ ProblemCardContent(json: $0.card) }) {
                    ProblemCardBody(model: model, card: card, answer: { o, route in
                        model.answerProblem(project: s.project, key: s.key, option: o.index + 1, route: route)
                    }, busy: s.sending)
                } else {
                    Text("Waiting for the proposal…").font(theme.body()).foregroundStyle(theme.muted)
                }
            }
            if let e = s?.error, !e.isEmpty {
                Text(e).font(theme.small()).foregroundStyle(theme.attention)
                    .accessibilityIdentifier("problem-sheet:error")
            }
        }
        .padding(theme.spacingLarge)
        .frame(minWidth: features.sheetMinimum(520).map { CGFloat($0) }, minHeight: features.sheetMinimum(420).map { CGFloat($0) })
        .accessibilityIdentifier("problem-sheet")
    }
}

/// `mason://diagnosis/<id>`: one diagnosis session: who it is about, the model, how it stands, what
/// the agent said and did so far, the card when it is ready, and Talk to it.
struct DiagnosisPage: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let id: String

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: theme.spacing) {
                Text("Diagnosis").font(theme.title())
                if let v = model.diagnosisView {
                    if v.missing {
                        Text("No diagnosis \(id).").font(theme.body()).foregroundStyle(theme.muted)
                    } else {
                        header(v)
                        transcript
                        if let card = ProblemCardContent(json: v.card) {
                            ProblemCardBody(model: model, card: card, answer: nil)
                                .accessibilityIdentifier("diagnosis-card")
                            Text("Choose from the project card: Make fixes.").font(theme.small()).foregroundStyle(theme.muted)
                        }
                        talk
                    }
                } else {
                    Text("Loading…").font(theme.body()).foregroundStyle(theme.muted)
                }
            }
            .padding(theme.spacingLarge)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .accessibilityIdentifier("diagnosis-page")
    }

    private func header(_ v: Mason_V1_DiagnosisView) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(v.subject).font(theme.body(.semibold)).accessibilityIdentifier("diagnosis-subject")
            if !v.ranOn.isEmpty { Text(v.ranOn).font(theme.small()).foregroundStyle(theme.muted).accessibilityIdentifier("diagnosis-model") }
            Text(v.state).font(theme.small()).foregroundStyle(theme.muted).accessibilityIdentifier("diagnosis-state")
        }
    }

    private var transcript: some View {
        VStack(alignment: .leading, spacing: theme.spacing) {
            ChatTranscriptContent(model: model, session: model.diagnosisTranscript)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityIdentifier("diagnosis-transcript")
    }

    private var talk: some View {
        VStack(alignment: .leading, spacing: theme.spacingSmall) {
            Button("Talk to it") { model.talkToDiagnosis(id) }
                .buttonStyle(.bordered)
                .disabled(!model.canAct)
                .accessibilityIdentifier("diagnosis-talk")
            if let e = model.diagnosisChatError {
                Text(e).font(theme.small()).foregroundStyle(theme.attention)
            }
            HandoffNoticeLine(model: model) { $0.origin == .diagnosis(id) }
        }
    }
}
