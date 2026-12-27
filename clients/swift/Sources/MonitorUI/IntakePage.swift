// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import MonitorCore
import SwiftUI

/// The Intake page (#1752): issues from the trackers of every project, grouped by what each needs
/// next. Issue text is shown as plain text: no link in it is followed.
struct IntakePage: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    var compact = false
    @State private var open: String?
    @State private var note = ""
    @State private var dismissReason = ""
    @State private var confirmPost = false
    @State private var asking: IntakeEntry?
    @State private var editing: [IntakePartEdit] = []

    var body: some View {
        let groups = model.intakeGroups()
        VStack(alignment: .leading, spacing: theme.spacingLarge) {
            section("Intake", theme: theme) {
                if model.sidebar == nil {
                    ViewLoadingView(model: model, page: .sidebar, name: "Intake")
                } else if groups.isEmpty {
                    Text("Nothing is waiting in intake.").font(theme.body()).foregroundStyle(theme.muted)
                }
                if model.intakeNeedsYouCount > 0 {
                    Text("\(model.intakeNeedsYouCount) need you").font(theme.body(.semibold)).foregroundStyle(theme.attention)
                        .accessibilityIdentifier("intake:needs-you-count")
                }
                ForEach(groups, id: \.group) { g in
                    VStack(alignment: .leading, spacing: theme.spacingSmall) {
                        Text("\(g.group.title) (\(g.entries.count))").font(theme.body(.semibold))
                            .accessibilityIdentifier("intake-group:\(g.group.rawValue)")
                        ForEach(g.entries) { e in entryView(e) }
                    }
                }
            }
        }
        .accessibilityIdentifier("intake-page")
        .confirmationDialog("Post this note to the issue?", isPresented: $confirmPost) {
            Button("Post to issue") { sendNote(post: true) }
            Button("Keep it private") { sendNote(post: false) }
            Button("Cancel", role: .cancel) {}
        } message: { Text("Everyone who can read the issue will see it.") }
    }

    private func sendNote(post: Bool) {
        if let e = asking ?? openEntry(), e.task != 0 { model.intakeNote(task: e.task, text: note, post: post) }
        note = ""
        asking = nil
    }

    private func openEntry() -> IntakeEntry? { model.intakeEntries().first { $0.id == open } }

    @ViewBuilder private func entryView(_ e: IntakeEntry) -> some View {
        VStack(alignment: .leading, spacing: theme.spacingSmall) {
            Button { open = open == e.id ? nil : e.id } label: {
                HStack(alignment: .firstTextBaseline, spacing: theme.spacing) {
                    Text(verbatim: e.project).foregroundStyle(theme.muted)
                    Text(verbatim: "#\(e.number)").font(theme.body(.semibold))
                    Text(verbatim: e.title).lineLimit(1)
                    if e.outsider { Text("outside").font(theme.small()).foregroundStyle(theme.attention) }
                    if !e.author.isEmpty { Text(verbatim: e.author).foregroundStyle(theme.muted) }
                    if e.createdMs > 0 { Text(Format.duration(ms: model.daemonNow() > e.createdMs ? model.daemonNow() - e.createdMs : 0)).foregroundStyle(theme.muted) }
                    ForEach(e.labels, id: \.self) { Text(verbatim: $0).font(theme.small()).foregroundStyle(theme.muted) }
                    if !e.summary.isEmpty { Text(verbatim: e.summary).foregroundStyle(theme.muted).lineLimit(1) }
                }
                .font(theme.body())
            }
            .buttonStyle(.plain)
            .accessibilityIdentifier(e.id)
            if open == e.id { detail(e) }
        }
    }

    @ViewBuilder private func detail(_ e: IntakeEntry) -> some View {
        VStack(alignment: .leading, spacing: theme.spacingSmall) {
            if !e.body.isEmpty { Text(verbatim: e.body).font(theme.body()).textSelection(.enabled) }
            if let b = e.brief { briefView(b) }
            if e.task != 0 {
                TaskLink(title: "Open the task and its chat") { model.go(.task(e.task)) }
            }
            if e.group == .split, let b = e.brief, model.canAct { splitEditor(e, b) }
            if model.canAct { actions(e) }
            if model.canAct, e.task != 0 {
                TextField("Note", text: $note, axis: .vertical).textFieldStyle(.roundedBorder)
                    .accessibilityIdentifier("intake-note:\(e.id)")
            }
        }
        .padding(.leading, theme.spacingLarge)
    }

    @ViewBuilder private func briefView(_ b: Mason_V1_IntakeRefine) -> some View {
        VStack(alignment: .leading, spacing: theme.spacingSmall) {
            HStack {
                Text("Brief: \(b.verdict.isEmpty ? b.marker : b.verdict)").font(theme.body(.semibold))
                if b.stale { Text("stale").foregroundStyle(theme.attention).accessibilityIdentifier("intake-stale") }
                if b.earlierBriefs > 0 { Text("\(b.earlierBriefs) earlier").foregroundStyle(theme.muted) }
            }
            if !b.why.isEmpty { Text(verbatim: b.why) }
            if !b.questionsForOwner.isEmpty {
                Text("For you").font(theme.body(.semibold))
                ForEach(b.questionsForOwner, id: \.self) { Text(verbatim: "• \($0)") }
            }
            if !b.questionsForReporter.isEmpty {
                Text("For the reporter").font(theme.body(.semibold))
                ForEach(b.questionsForReporter, id: \.self) { Text(verbatim: "• \($0)") }
            }
            if b.verdict == "needs_owner" {
                Text("\(b.retriesLeft) automatic re-refines left").foregroundStyle(theme.muted)
            }
            ForEach(Array(b.parts.enumerated()), id: \.offset) { i, p in
                Text(verbatim: "\(i + 1). \(p.title)")
            }
        }
    }

    @ViewBuilder private func actions(_ e: IntakeEntry) -> some View {
        let names = MonitorModel.intakeButtons(e, splitSupported: true)
        HStack {
            ForEach(names, id: \.self) { n in
                Button(n) { act(n, e) }.buttonStyle(.bordered)
                    .accessibilityIdentifier("intake-action:\(n):\(e.id)")
            }
        }
    }

    private func act(_ name: String, _ e: IntakeEntry) {
        switch name {
        case "Enqueue":
            if e.task != 0 { model.intakeApprove(task: e.task, explore: true) }
            else { model.intakeTake(project: e.project, number: e.number, queued: true) }
        case "Propose": model.intakeTake(project: e.project, number: e.number, queued: false)
        case "Refine": model.intakeRefine(task: e.task, note: note); note = ""
        case "Add note", "Answer":
            if name == "Answer" { model.intakeNote(task: e.task, text: note, post: false); note = "" }
            else { asking = e; confirmPost = !note.isEmpty }
        case "Ask reporter":
            if let b = e.brief, note.isEmpty { note = MonitorModel.askReporterText(b) }
            else { asking = e; confirmPost = !note.isEmpty }
        case "Approve", "Approve anyway": model.intakeApprove(task: e.task, explore: name == "Approve anyway")
        case "Approve and explore", "Approve as one": model.intakeApprove(task: e.task, explore: true)
        case "Approve split": model.intakeApproveSplit(task: e.task)
        case "Dismiss":
            if e.task != 0 { model.reject(e.task, reason: dismissReason) }
            else { model.intakeDismiss(project: e.project, number: e.number, reason: dismissReason) }
        case "Reject": model.reject(e.task, reason: dismissReason)
        case "Open issue": if let u = URL(string: e.url), !e.url.isEmpty { openURL(u) }
        default: break
        }
    }

    @Environment(\.openURL) private var openURL

    /// The parts of a split: rename, remove, then keep. Approve split uses what was kept.
    @ViewBuilder private func splitEditor(_ e: IntakeEntry, _ b: Mason_V1_IntakeRefine) -> some View {
        let parts = editing.isEmpty ? b.parts.map { IntakePartEdit($0) } : editing
        VStack(alignment: .leading, spacing: theme.spacingSmall) {
            ForEach(Array(parts.enumerated()), id: \.offset) { i, p in
                HStack {
                    TextField("Title", text: Binding(
                        get: { (editing.isEmpty ? parts : editing)[i].title },
                        set: { v in if editing.isEmpty { editing = parts }; editing[i].title = v }))
                        .textFieldStyle(.roundedBorder)
                    Button("Remove") {
                        if editing.isEmpty { editing = parts }
                        editing[i].drop = true
                    }.accessibilityIdentifier("intake-part-remove:\(i)")
                    if p.drop { Text("removed").foregroundStyle(theme.muted) }
                }
            }
            Button("Save parts") { model.intakeSaveSplit(task: e.task, parts: parts); editing = [] }
                .accessibilityIdentifier("intake-split-save")
        }
    }
}
