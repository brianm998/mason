// SPDX-License-Identifier: GPL-3.0-or-later

import MonitorCore
import SwiftUI

/// Whether the transcript is a lazy stack (it is, for long sessions); the offscreen snapshot
/// tests turn it off because `ImageRenderer` draws no lazy content.
private struct ChatLazyKey: EnvironmentKey { static let defaultValue = true }
extension EnvironmentValues {
    var chatLazy: Bool {
        get { self[ChatLazyKey.self] }
        set { self[ChatLazyKey.self] = newValue }
    }
}

/// The owner's chat with an agent (s1661), the same for every provider: the transcript from
/// `ChatRows`, the composer, Stop, and a header with the provider, model and access. The logic is
/// in MonitorCore (`ChatComposer`, `ChatControls`, `ChatHeader`); this draws it. It shows the
/// model's open session (`openOwnerSession(id, seed:)`), so the sheet and the Instructions dialog
/// give it only a session id and an optional first message.
struct ChatView: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    /// Follows new content unless the owner scrolled up (`ChatFollow`, s2294).
    @State private var follow = ChatFollow()

    private var session: OwnerSessionTranscript { model.ownerSession ?? OwnerSessionTranscript() }

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacing) {
            ChatHeaderView(model: model, session: session)
            ChatTranscriptView(model: model, session: session, follow: $follow)
            if let e = model.ownerSessionError {
                Text(e).font(theme.small()).foregroundStyle(theme.attention)
                    .accessibilityIdentifier("chat-error")
            }
            ChatQueuedView(model: model)
            ChatComposerView(model: model, session: session)
        }
        .accessibilityIdentifier("chat-view")
    }
}

/// Task number and title, provider, model, access and context fill, and the picker.
struct ChatHeaderView: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let session: OwnerSessionTranscript

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: theme.spacing) {
            LinkedText(model: model, text: ChatHeader.line(session, title: session.task.map(model.taskTitle) ?? ""), font: theme.body(.semibold))
                .lineLimit(2)
                .accessibilityIdentifier("chat-header")
            Spacer(minLength: 0)
            if let c = model.chatChoices, !c.accounts.isEmpty { picker(c) }
        }
    }

    private func picker(_ c: ChatChoices) -> some View {
        ChoiceMenu(
            choices: c, account: session.account, model: session.model, effort: session.effort, access: session.access,
            enabled: ChatControls.canChangeSettings(session),
            onAccount: { model.changeSessionSettings(account: $0) }, onModel: { model.changeSessionSettings(model: $0) },
            onEffort: { model.changeSessionSettings(effort: $0) }, onAccess: { model.changeSessionSettings(access: $0) })
    }
}

/// The account, model, effort and (when `access` is given) access menu: the chat header's picker,
/// and the Review popup's (#2082). Effort is left out where the account's adapter takes none.
struct ChoiceMenu: View {
    let choices: ChatChoices
    let account: String
    let model: String
    let effort: String
    var access: String?
    var enabled = true
    let onAccount: (String) -> Void
    let onModel: (String) -> Void
    let onEffort: (String) -> Void
    var onAccess: (String) -> Void = { _ in }

    var body: some View {
        let c = choices
        return Menu("Change") {
            Section("Account") {
                ForEach(c.accounts) { a in
                    check(a.label, on: a.name == account) { onAccount(a.name) }
                }
            }
            Section("Model") {
                ForEach(c.models(for: account), id: \.self) { m in
                    check(ChatChoices.modelLabel(m, defaultModel: c.account(account)?.defaultModel ?? ""), on: m == model) { onModel(m) }
                }
            }
            if c.effortLevels(for: account).count > 1 {
                Section("Effort") {
                    ForEach(c.effortLevels(for: account), id: \.self) { e in
                        check(e.isEmpty ? "default effort" : e, on: e == effort) { onEffort(e) }
                    }
                }
            }
            if let access {
                Section("Access") {
                    ForEach(c.accessOptions(for: account), id: \.value) { o in
                        check(o.label, on: o.value == access) { onAccess(o.value) }
                            .disabled(!o.enabled)
                    }
                }
            }
        }
        .menuStyle(.borderlessButton).fixedSize()
        .disabled(!enabled)
        .accessibilityIdentifier("chat-picker")
    }

    private func check(_ title: String, on: Bool, _ action: @escaping () -> Void) -> some View {
        Button(action: action) {
            if on { Label(title, systemImage: "checkmark") } else { Text(title) }
        }
    }
}

/// The rows, the live text, the working indicator and the bottom marker.
struct ChatTranscriptContent: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let session: OwnerSessionTranscript

    static let bottom = "chat-bottom"

    var body: some View {
        ForEach(ChatRows.rows(session.messages)) { row in
            ChatRowView(model: model, row: row)
        }
        if ChatControls.showsPartial(session) {
            ChatBubble(model: model, text: session.partial, owner: false)
                .accessibilityIdentifier("chat-partial")
        }
        if ChatControls.showsWorking(session) {
            HStack(spacing: theme.spacing / 2) {
                ProgressView().controlSize(.small)
                Text("Working…").font(theme.small()).foregroundStyle(theme.muted)
            }
            .accessibilityIdentifier("chat-working")
        }
        Color.clear.frame(height: 1).id(Self.bottom)
    }
}

/// What the transcript's scroll view measured: the content's offset from its top and its height.
private struct ChatScrollMetrics: Equatable {
    var offset: CGFloat = 0
    var content: CGFloat = 0
}

private struct ChatScrollKey: PreferenceKey {
    static let defaultValue = ChatScrollMetrics()
    static func reduce(value: inout ChatScrollMetrics, nextValue: () -> ChatScrollMetrics) { value = nextValue() }
}

private struct ChatViewportKey: PreferenceKey {
    static let defaultValue: CGFloat = 0
    static func reduce(value: inout CGFloat, nextValue: () -> CGFloat) { value = max(value, nextValue()) }
}

/// The transcript. Whether it follows is `ChatFollow`'s: the scroll view reports its offset and
/// heights, and every content change (messages, live text, the working indicator, the queue, a
/// turn starting or ending, a row that grows) scrolls to the bottom while pinned, or offers Jump to
/// latest when the owner has scrolled up. Sending always goes to the bottom.
struct ChatTranscriptView: View {
    @Environment(\.theme) var theme
    @Environment(\.chatLazy) var lazy
    let model: MonitorModel
    let session: OwnerSessionTranscript
    @Binding var follow: ChatFollow
    @State private var viewport: CGFloat = 0
    @State private var metrics = ChatScrollMetrics()

    private static let space = "chat-scroll"

    private var content: ChatTranscriptContent { ChatTranscriptContent(model: model, session: session) }

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                Group {
                    if lazy {
                        LazyVStack(alignment: .leading, spacing: theme.spacing) { content }
                    } else {
                        VStack(alignment: .leading, spacing: theme.spacing) { content }
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(GeometryReader { g in
                    Color.clear.preference(
                        key: ChatScrollKey.self,
                        value: ChatScrollMetrics(offset: -g.frame(in: .named(Self.space)).minY, content: g.size.height))
                })
            }
            .coordinateSpace(name: Self.space)
            .background(GeometryReader { g in Color.clear.preference(key: ChatViewportKey.self, value: g.size.height) })
            .frame(minHeight: 280)
            .overlay(alignment: .bottom) {
                if follow.showsJump {
                    Button {
                        if follow.jumped() { toBottom(proxy) }
                    } label: {
                        Label("Jump to latest", systemImage: "arrow.down")
                            .font(theme.small(.semibold))
                            .padding(.horizontal, theme.spacing).padding(.vertical, theme.spacing / 2)
                            .background(Capsule().fill(theme.surface))
                            .overlay(Capsule().stroke(theme.border))
                    }
                    .buttonStyle(.plain).touchTarget()
                    .padding(.bottom, theme.spacing)
                    .accessibilityIdentifier("chat-jump-latest")
                }
            }
            .onPreferenceChange(ChatViewportKey.self) { viewport = $0 }
            .onPreferenceChange(ChatScrollKey.self) { metrics = $0 }
            .onChange(of: metrics) { old, m in
                follow.scrolled(offset: Double(m.offset), content: Double(m.content), viewport: Double(viewport))
                // A row that grew (a long message, a tool row opening) is new content too.
                if m.content > old.content { changed(proxy) }
            }
            .onChange(of: session.messages) { changed(proxy) }
            .onChange(of: session.partial) { changed(proxy) }
            .onChange(of: session.working) { changed(proxy) }
            .onChange(of: ChatControls.showsWorking(session)) { changed(proxy) }
            .onChange(of: model.chatComposer.queued) { changed(proxy) }
            .onChange(of: model.chatComposer.submitted) { if follow.sent() { toBottom(proxy) } }
            .onAppear { toBottom(proxy) }
        }
    }

    private func changed(_ proxy: ScrollViewProxy) {
        if follow.contentChanged().scroll { toBottom(proxy) }
    }

    private func toBottom(_ proxy: ScrollViewProxy) {
        proxy.scrollTo(ChatTranscriptContent.bottom, anchor: .bottom)
    }
}

struct ChatRowView: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let row: ChatRows.Row

    var body: some View {
        switch row {
        case .owner(let m): ChatBubble(model: model, text: m.text, owner: true)
        case .agent(let m): ChatBubble(model: model, text: m.text, owner: false)
        case .tool(let m, let edit):
            if let e = edit?.edit { ChatEditCard(title: ChatRows.toolLine(m), edit: e) }
            else { ChatToolLine(message: m) }
        case .edit(let m):
            if let e = m.edit { ChatEditCard(title: e.tool.isEmpty ? "Edit" : e.tool, edit: e) }
        case .plan(let m): ChatPlanCard(items: m.plan)
        case .notice(let m):
            Text(m.text).font(theme.small()).foregroundStyle(theme.muted)
                .frame(maxWidth: .infinity, alignment: .center)
                .accessibilityIdentifier("chat-notice:\(m.id)")
        }
    }
}

/// A message with markdown: headings, lists, inline styling, links and fenced code.
struct ChatBubble: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let text: String
    let owner: Bool

    var body: some View {
        HStack(spacing: 0) {
            if owner { Spacer(minLength: theme.spacingLarge * 3) }
            VStack(alignment: .leading, spacing: theme.spacing / 2) {
                ForEach(Array(ChatMarkdown.blocks(text).enumerated()), id: \.offset) { _, b in block(b) }
            }
            .padding(theme.spacing)
            .background(RoundedRectangle(cornerRadius: theme.radius).fill(owner ? theme.accent.opacity(0.15) : theme.surface))
            if !owner { Spacer(minLength: theme.spacingLarge * 3) }
        }
        .accessibilityIdentifier(owner ? "chat-owner" : "chat-agent")
    }

    @ViewBuilder private func block(_ b: ChatBlock) -> some View {
        switch b {
        case .heading(let level, let t):
            inline(t, font: level <= 1 ? theme.title() : theme.body(.semibold))
        case .paragraph(let t):
            inline(t, font: theme.body())
        case .list(let ordered, let items):
            VStack(alignment: .leading, spacing: 2) {
                ForEach(Array(items.enumerated()), id: \.offset) { i, item in
                    HStack(alignment: .firstTextBaseline, spacing: theme.spacing / 2) {
                        Text(ordered ? "\(i + 1)." : "•").font(theme.body()).foregroundStyle(theme.muted)
                        inline(item, font: theme.body())
                    }
                }
            }
        case .code(let lang, let t):
            ChatCodeBlock(model: model, language: lang, text: t)
        }
    }

    private func inline(_ s: String, font: Font) -> some View {
        let base = (try? AttributedString(
            markdown: s, options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace))) ?? AttributedString(s)
        return LinkedText(model: model, text: s, font: font, selectable: true, base: base)
            .frame(maxWidth: .infinity, alignment: .leading)
    }
}

struct ChatCodeBlock: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let language: String
    let text: String

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text(language.isEmpty ? "code" : language).font(theme.small()).foregroundStyle(theme.muted)
                Spacer(minLength: 0)
                Button("Copy") { (model.copier ?? copyToPasteboard)(text) }
                    .buttonStyle(.plain).font(theme.small()).foregroundStyle(theme.link).touchTarget()
                    .accessibilityIdentifier("chat-copy")
            }
            .padding(.horizontal, theme.spacing).padding(.vertical, theme.spacing / 2)
            Divider()
            ScrollView(.horizontal) {
                Text(text).font(theme.mono()).textSelection(.enabled)
                    .padding(theme.spacing).fixedSize(horizontal: true, vertical: true)
            }
        }
        .background(RoundedRectangle(cornerRadius: theme.radius).fill(theme.background))
        .overlay(RoundedRectangle(cornerRadius: theme.radius).stroke(theme.border))
    }
}

/// A tool call: one line, opened to the adapter's summary of its input.
struct ChatToolLine: View {
    @Environment(\.theme) var theme
    let message: ChatMessage
    @State private var open = false

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacing / 2) {
            Button { open.toggle() } label: {
                HStack(spacing: theme.spacing / 2) {
                    Image(systemName: open ? "chevron.down" : "chevron.right").font(theme.small())
                    Text(ChatRows.toolLine(message)).font(theme.small()).lineLimit(1)
                    Spacer(minLength: 0)
                }
                .foregroundStyle(theme.muted).contentShape(Rectangle())
            }
            .buttonStyle(.plain).touchTarget()
            if open {
                Text(message.tool?.input ?? message.text).font(theme.mono()).foregroundStyle(theme.muted)
                    .textSelection(.enabled).padding(.leading, theme.spacingLarge)
            }
        }
        .accessibilityIdentifier("chat-tool:\(message.id)")
    }
}

/// A file edit as a compact diff.
struct ChatEditCard: View {
    @Environment(\.theme) var theme
    let title: String
    let edit: ChatEdit

    var body: some View {
        let d = ChatDiff.lines(old: edit.old, new: edit.new)
        VStack(alignment: .leading, spacing: 0) {
            Text(edit.path.isEmpty ? title : "\(title) · \(edit.path)").font(theme.small(.semibold)).foregroundStyle(theme.muted)
                .lineLimit(1).padding(theme.spacing / 2)
            Divider()
            VStack(alignment: .leading, spacing: 0) {
                ForEach(Array(d.lines.enumerated()), id: \.offset) { _, l in
                    Text("\(l.kind == .added ? "+" : (l.kind == .removed ? "-" : " ")) \(l.text)")
                        .font(theme.mono()).foregroundStyle(l.kind == .context ? theme.muted : theme.text)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(l.kind == .added ? theme.ok.opacity(0.18) : (l.kind == .removed ? theme.attention.opacity(0.18) : Color.clear))
                }
                if d.more > 0 || edit.truncated {
                    Text(d.more > 0 ? "… \(d.more) more lines" : "… cut short").font(theme.small()).foregroundStyle(theme.muted)
                }
            }
            .padding(theme.spacing / 2)
        }
        .background(RoundedRectangle(cornerRadius: theme.radius).fill(theme.background))
        .overlay(RoundedRectangle(cornerRadius: theme.radius).stroke(theme.border))
        .accessibilityIdentifier("chat-edit")
    }
}

/// The agent's latest plan as a checklist.
struct ChatPlanCard: View {
    @Environment(\.theme) var theme
    let items: [ChatPlanItem]

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text("Plan").font(theme.small(.semibold)).foregroundStyle(theme.muted)
            ForEach(Array(items.enumerated()), id: \.offset) { _, i in
                HStack(alignment: .firstTextBaseline, spacing: theme.spacing / 2) {
                    Image(systemName: i.status == "done" ? "checkmark.circle.fill" : (i.status == "doing" ? "circle.lefthalf.filled" : "circle"))
                        .foregroundStyle(i.status == "done" ? theme.ok : theme.muted)
                    Text(i.text).font(theme.body()).strikethrough(i.status == "done")
                }
            }
        }
        .padding(theme.spacing)
        .background(RoundedRectangle(cornerRadius: theme.radius).fill(theme.surface))
        .accessibilityIdentifier("chat-plan")
    }
}

/// Messages typed while the agent replies: sent when the turn ends, removable until then.
struct ChatQueuedView: View {
    @Environment(\.theme) var theme
    let model: MonitorModel

    var body: some View {
        ForEach(model.chatComposer.queued) { q in
            HStack(spacing: theme.spacing) {
                Text("Queued").font(theme.small(.semibold)).foregroundStyle(theme.attention)
                Text(q.text).font(theme.small()).lineLimit(1).foregroundStyle(theme.muted)
                Spacer(minLength: 0)
                Button("Remove") { model.chatComposer.removeQueued(q.id) }
                    .buttonStyle(.plain).font(theme.small()).foregroundStyle(theme.link).touchTarget()
                    .accessibilityIdentifier("chat-unqueue:\(q.id)")
            }
            .accessibilityIdentifier("chat-queued:\(q.id)")
        }
    }
}

/// Several lines; Return sends, Shift-Return adds a line; Up/Down walk through earlier messages
/// (in an empty field, or one still holding an unedited earlier message); Stop (and Esc) while the
/// agent works.
struct ChatComposerView: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let session: OwnerSessionTranscript

    var body: some View {
        let draft = Binding(
            get: { model.chatComposer.draft },
            set: { new in
                let old = model.chatComposer.draft
                if old != new { model.chatComposer.draftChanged(old: old, new: new) }
            })
        VStack(alignment: .leading, spacing: theme.spacing / 2) {
            TextEditor(text: draft)
                .font(theme.body()).scrollContentBackground(.hidden)
                .frame(minHeight: theme.spacingLarge * 2.5, maxHeight: theme.spacingLarge * 7)
                .padding(theme.spacing / 2)
                .background(RoundedRectangle(cornerRadius: theme.radius).fill(theme.surface))
                .overlay(alignment: .topLeading) {
                    if model.chatComposer.draft.isEmpty {
                        Text("Write to the agent. Return sends, Shift-Return adds a line.")
                            .font(theme.body()).foregroundStyle(theme.muted)
                            .padding(theme.spacing).allowsHitTesting(false)
                    }
                }
                .onKeyPress(.return, phases: .down) { press in
                    if press.modifiers.contains(.shift) { return .ignored }
                    model.submitChat()
                    return .handled
                }
                .onKeyPress(.upArrow, phases: .down) { _ in
                    model.chatComposer.historyUp(session.messages) ? .handled : .ignored
                }
                .onKeyPress(.downArrow, phases: .down) { _ in
                    model.chatComposer.historyDown(session.messages) ? .handled : .ignored
                }
                .accessibilityIdentifier("session-input")
            HStack(spacing: theme.spacing) {
                if model.chatComposer.canUndoFence {
                    Button("Undo code block") { model.chatComposer.undoFence() }
                        .buttonStyle(.plain).font(theme.small()).foregroundStyle(theme.link)
                        .accessibilityIdentifier("chat-undo-fence")
                }
                Spacer(minLength: 0)
                if ChatControls.canStop(session) {
                    Button("Stop") { model.stopOwnerSession() }
                        .keyboardShortcut(.cancelAction)
                        .accessibilityIdentifier("chat-stop")
                }
                Button(session.working ? "Queue" : "Send") { model.submitChat() }
                    .disabled(!model.chatComposer.canSend || !ChatControls.canWrite(session))
                    .accessibilityIdentifier("chat-send")
            }
        }
    }
}

/// The ended sessions, each with Reopen.
struct SessionHistoryList: View {
    @Environment(\.theme) var theme
    let model: MonitorModel

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacing) {
            Text("Session history").font(theme.title())
            let entries = model.sessionHistory ?? []
            if model.sessionHistory == nil {
                Text("Loading…").font(theme.small()).foregroundStyle(theme.muted)
            } else if entries.isEmpty {
                Text("No ended sessions.").font(theme.small()).foregroundStyle(theme.muted)
            }
            ScrollView {
                VStack(alignment: .leading, spacing: theme.spacing / 2) {
                    ForEach(entries) { e in
                        HStack {
                            Text(e.label).font(theme.body()).lineLimit(1)
                            Spacer(minLength: 0)
                            Button("Reopen") { model.reopenOwnerSession(e.id) }
                                .accessibilityIdentifier("session-reopen:\(e.id)")
                        }
                    }
                }
            }
            if let e = model.chatOpenError { Text(e).font(theme.small()).foregroundStyle(theme.attention) }
            HStack { Spacer(); Button("Close") { model.sessionHistoryOpen = false }.keyboardShortcut(.cancelAction) }
        }
        .padding(theme.spacingLarge).frame(minWidth: 480, minHeight: 280)
        .accessibilityIdentifier("session-history")
    }
}
