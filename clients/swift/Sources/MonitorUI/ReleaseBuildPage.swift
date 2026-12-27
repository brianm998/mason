// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import MonitorCore
import SwiftUI

/// The release build page (#1702): progress, CI runs, a log tail, the failure box with the
/// buttons that are safe for the outcome, artifacts, notes, the draft and the train's history.
/// The view is pushed by the daemon while the page is open, so the log tail follows without a
/// poll. There is no Publish control: publishing is the owner's step on GitHub.
/// `readOnly` is the phone's view: no buttons that act.
struct ReleaseBuildPage: View {
    @Environment(\.theme) private var theme
    let model: MonitorModel
    let id: UInt64
    var readOnly: Bool?
    @Environment(\.features) private var features
    private var isReadOnly: Bool { features.releasesReadOnly(override: readOnly) }
    @State private var editing = false
    @State private var draftNotes = ""
    @State private var confirmRegenerate = false

    private var view: Mason_V1_ReleaseView? { model.releaseBuild.flatMap { $0.id == id ? $0 : nil } }

    var body: some View {
        RestoringScroll(model: model, ready: view != nil) {
            VStack(alignment: .leading, spacing: theme.spacingLarge) {
                Button("Back") { model.goBack() }.accessibilityIdentifier("release-build-back")
                if let v = view {
                    if v.found { content(v) } else { Text("No build has the id \(id).").font(theme.body()).foregroundStyle(theme.attention) }
                } else {
                    Text("Loading build \(id)…").font(theme.body()).foregroundStyle(theme.muted)
                }
            }
            .padding(theme.spacingLarge)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .accessibilityIdentifier("release-build-page")
    }

    @ViewBuilder private func content(_ v: Mason_V1_ReleaseView) -> some View {
        VStack(alignment: .leading, spacing: theme.spacing) {
            Text(ReleaseBuild.headline(v)).font(theme.title()).accessibilityIdentifier(ReleaseBuild.id("headline"))
            Text(ReleaseBuild.isRunning(v) ? "running" : v.outcome).font(theme.body()).foregroundStyle(theme.muted)
                .accessibilityIdentifier(ReleaseBuild.id("outcome"))
        }
        if let reply = model.releaseRetryReplies[v.id], !reply.isEmpty {
            Text(reply).font(theme.body()).fixedSize(horizontal: false, vertical: true)
                .accessibilityIdentifier(ReleaseBuild.id("retry-reply"))
        }
        failureBox(v)
        block("Progress") {
            ForEach(Array(v.steps.enumerated()), id: \.offset) { i, s in
                Text(ReleaseBuild.stepLine(s)).font(theme.body()).accessibilityIdentifier(ReleaseBuild.id("step:\(i)"))
            }
            if v.steps.isEmpty { Text("No step has started.").font(theme.small()).foregroundStyle(theme.muted) }
        }
        block("CI runs") {
            ForEach(Array(v.runs.enumerated()), id: \.offset) { _, r in
                if let u = URL(string: r.url), !r.url.isEmpty { WebLink(title: ReleaseBuild.runText(r), url: u, font: theme.body()) }
                else { Text(ReleaseBuild.runText(r)).font(theme.body()) }
            }
            Text(ReleaseBuild.jobsMissing).font(theme.small()).foregroundStyle(theme.muted)
        }
        if !v.logTail.isEmpty && ReleaseBuild.failure(v) == nil {
            block("Log") { logLines(v.logTail) }
        }
        block("Artifacts") {
            ForEach(Array(v.artifacts.enumerated()), id: \.offset) { _, a in
                Text("\(a.name) · \(a.location)").font(theme.body())
            }
            if v.artifacts.isEmpty { Text("None yet.").font(theme.small()).foregroundStyle(theme.muted) }
        }
        downloads(v)
        notes(v)
        draft(v)
        history(v)
    }

    @ViewBuilder private func failureBox(_ v: Mason_V1_ReleaseView) -> some View {
        if let f = ReleaseBuild.failure(v) {
            VStack(alignment: .leading, spacing: theme.spacingSmall) {
                if !f.step.isEmpty { Text("Failed at \(f.step)").font(theme.body(.semibold)).foregroundStyle(theme.attention) }
                ForEach(Array(f.messages.enumerated()), id: \.offset) { _, m in Text(m).font(theme.body()) }
                logLines(f.lines)
                Text(f.nextAction).font(theme.body()).accessibilityIdentifier(ReleaseBuild.id("next-action"))
                if !isReadOnly {
                    HStack {
                        ForEach(ReleaseBuild.buttons(v), id: \.rawValue) { a in
                            Button(a.label) { model.pressRelease(a, v) }.accessibilityIdentifier(ReleaseBuild.id(a.rawValue))
                        }
                    }
                }
            }
            .padding(theme.spacing)
            .background(RoundedRectangle(cornerRadius: 8).fill(theme.attention.opacity(0.08)))
            .accessibilityIdentifier(ReleaseBuild.id("failure"))
        }
    }

    private func logLines(_ lines: [String]) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            ForEach(Array(lines.enumerated()), id: \.offset) { _, l in Text(l).font(theme.small()).foregroundStyle(theme.muted) }
        }
        .accessibilityIdentifier(ReleaseBuild.id("log"))
    }

    @ViewBuilder private func downloads(_ v: Mason_V1_ReleaseView) -> some View {
        switch ReleaseBuild.downloadsState(v) {
        case .hidden: EmptyView()
        case .notPublic:
            block("Downloads") {
                Text(ReleaseBuild.notPublicText).font(theme.body()).foregroundStyle(theme.muted)
                    .accessibilityIdentifier(ReleaseBuild.id("downloads-not-public"))
            }
            .accessibilityIdentifier(ReleaseBuild.id("downloads"))
        case .shown(let greyed):
            let d = v.downloads
            block("Downloads") {
                Text(ReleaseBuild.downloadsLine(d)).font(theme.body(.semibold)).accessibilityIdentifier(ReleaseBuild.id("downloads-total"))
                ForEach(d.assets, id: \.id) { a in
                    Text(ReleaseBuild.assetLine(a)).font(theme.body())
                        .accessibilityIdentifier(ReleaseBuild.id("downloads-asset:\(a.id)"))
                }
                DownloadsChart(bars: ReleaseBuild.downloadBars(d), id: ReleaseBuild.id("downloads-chart"), greyed: greyed)
                Button(ReleaseBuild.downloadsLinkText(v)) { model.go(.downloads) }.buttonStyle(.plain).font(theme.body())
                    .accessibilityIdentifier(ReleaseBuild.id("downloads-link"))
            }
            .foregroundStyle(greyed ? theme.muted : theme.text)
            .accessibilityIdentifier(ReleaseBuild.id("downloads"))
        }
    }

    @ViewBuilder private func notes(_ v: Mason_V1_ReleaseView) -> some View {
        block("Notes") {
            if v.notes.isEmpty { Text("No notes yet.").font(theme.small()).foregroundStyle(theme.muted) }
            else { Text(v.notes).font(theme.body()).accessibilityIdentifier(ReleaseBuild.id("notes")) }
            if v.notesEdited { Text("Edited by you.").font(theme.small()).foregroundStyle(theme.muted) }
            if !isReadOnly {
                if editing {
                    TextEditor(text: $draftNotes).frame(minHeight: 120).accessibilityIdentifier(ReleaseBuild.id("notes-editor"))
                    HStack {
                        Button("Save") { model.send(ReleaseBuild.notesEdit(v, text: draftNotes)); editing = false }
                            .accessibilityIdentifier(ReleaseBuild.id("notes-save"))
                        Button("Cancel") { editing = false }
                    }
                } else {
                    HStack {
                        Button("Edit") { draftNotes = v.notes; editing = true }.accessibilityIdentifier(ReleaseBuild.id("notes-edit"))
                        Button("Regenerate") {
                            if ReleaseBuild.regenerateNeedsConfirm(v) { confirmRegenerate = true }
                            else { model.send(ReleaseBuild.notesRegenerate(v, force: false)) }
                        }.accessibilityIdentifier(ReleaseBuild.id("notes-regenerate"))
                    }
                }
                if confirmRegenerate {
                    Text("Your edits to the notes will be replaced.").font(theme.small()).foregroundStyle(theme.attention)
                    HStack {
                        Button("Replace my edits") { model.send(ReleaseBuild.notesRegenerate(v, force: true)); confirmRegenerate = false }
                        Button("Keep them") { confirmRegenerate = false }
                    }
                }
            }
        }
    }

    @ViewBuilder private func draft(_ v: Mason_V1_ReleaseView) -> some View {
        block("Draft") {
            Text("Visibility: \(ReleaseBuild.visibilityText(v))").font(theme.body()).accessibilityIdentifier(ReleaseBuild.id("visibility"))
            if let u = ReleaseBuild.draftLink(v) {
                WebLink(title: ReleaseBuild.draftLabel, url: u, font: theme.body()).accessibilityIdentifier(ReleaseBuild.id("draft-link"))
            } else {
                Text(ReleaseBuild.draftMissing).font(theme.small()).foregroundStyle(theme.muted)
                    .accessibilityIdentifier(ReleaseBuild.id("draft-missing"))
            }
        }
    }

    @ViewBuilder private func history(_ v: Mason_V1_ReleaseView) -> some View {
        block("History") {
            ForEach(ReleaseBuild.history(v), id: \.version) { g in
                HStack(spacing: theme.spacingSmall) {
                    Text(g.version).font(theme.body(.semibold))
                    ForEach(g.builds, id: \.id) { b in
                        Button(b.text) { if b.id != v.id { model.go(.release(b.id)) } }.buttonStyle(.plain)
                            .font(theme.body(b.isPublic ? .semibold : .regular))
                    }
                }
                .accessibilityIdentifier(ReleaseBuild.id("history:\(g.version)"))
            }
            if !isReadOnly && model.isOwner { cleanup(v) }
        }
    }

    @ViewBuilder private func cleanup(_ v: Mason_V1_ReleaseView) -> some View {
        Button("Delete superseded drafts") { model.listSupersededDrafts(v) }
            .accessibilityIdentifier(ReleaseBuild.id("cleanup"))
        if let l = model.releaseCleanupList, !l.isEmpty {
            Text("These drafts will be deleted:").font(theme.small())
            ForEach(l, id: \.self) { Text($0).font(theme.small()) }
            HStack {
                Button("Delete \(l.count)") { model.deleteSupersededDrafts(v) }.accessibilityIdentifier(ReleaseBuild.id("cleanup-confirm"))
                Button("Cancel") { model.releaseCleanupList = nil }
            }
        }
        if let r = model.releaseCleanupResult { Text(r).font(theme.small()).foregroundStyle(theme.muted) }
    }

    @ViewBuilder private func block<C: View>(_ title: String, @ViewBuilder _ c: () -> C) -> some View {
        VStack(alignment: .leading, spacing: theme.spacingSmall) {
            Text(title).font(theme.body(.semibold))
            c()
        }
    }
}
