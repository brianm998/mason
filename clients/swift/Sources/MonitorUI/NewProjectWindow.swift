// SPDX-License-Identifier: GPL-3.0-or-later

#if os(macOS)
import AppKit
import MonitorCore
import SwiftUI
import UniformTypeIdentifiers

/// The window scene's id (`Window(id:)` in the app, `openWindow(id:)` everywhere that opens it).
public let NewProjectWindowID = "new-project"

/// The window scene's content: sets the theme the shared views read.
public struct NewProjectWindow: View {
    @Environment(\.colorScheme) private var scheme
    let model: MonitorModel
    /// The model that installs monitor updates (the primary window's); a held restart is asked
    /// about here too, so the owner sees it in the window they are working in.
    let restartModel: MonitorModel?

    public init(model: MonitorModel, restartModel: MonitorModel? = nil) {
        self.model = model
        self.restartModel = restartModel
    }

    public var body: some View {
        let theme = Theme(dark: scheme == .dark, scale: model.textScale)
        let updater = restartModel ?? model
        VStack(spacing: 0) {
            NewProjectRestartBanner(model: updater)
            NewProjectRoot(model: model)
        }
        .monitorRestartAlert(model: updater)
        .environment(\.theme, theme)
        .foregroundStyle(theme.text)
        .background(theme.background)
    }
}

/// A held monitor restart, shown at the top of the New Project window while the owner said Later.
struct NewProjectRestartBanner: View {
    @Environment(\.theme) var theme
    let model: MonitorModel

    var body: some View {
        if let p = model.pendingRestart, !p.asking {
            HStack(spacing: theme.spacingSmall) {
                Image(systemName: "arrow.triangle.2.circlepath")
                Text("The new monitor is ready; restart to use it.").font(theme.small())
                Spacer()
                Button("Restart to update") { model.askRestart() }
                    .accessibilityIdentifier("new-project-restart")
            }
            .padding(.horizontal, theme.spacingSmall).padding(.vertical, 6)
            .background(theme.slow.opacity(0.15))
            .accessibilityIdentifier("new-project-restart-banner")
        }
    }
}

/// The New Project window (File > New Project…): the chat with the setup agent on the left; the brief, the machines, the
/// setup steps, Create and the starter tasks on the right. Desktop only, like Add Project; the
/// iOS app shares this module and never builds it. The rules and the words are in MonitorCore
/// (`NewProjectState`, `NewProjectRules`, `NewProjectWords`); this draws them.
struct NewProjectRoot: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    @State private var prompt = ""
    @State private var mode = NewProjectMode.design

    var body: some View {
        Group {
            if let s = model.newProject, !s.starting {
                NewProjectContent(model: model, state: s)
                    .onAppear { if let id = s.session, model.ownerSessionDialog != id { model.attachNewProject(id) } }
            } else if model.newProject?.starting == true {
                Text("Starting the session…").font(theme.body()).foregroundStyle(theme.muted)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                start
            }
        }
        .frame(minWidth: 980, minHeight: 640)
        .accessibilityIdentifier("new-project-window")
    }

    private var start: some View {
        NewProjectStart(model: model, mode: $mode, prompt: $prompt)
    }
}

/// The start screen: first the choice, then (for a design) the large description editor. Its
/// state is passed in so a test can draw either choice.
struct NewProjectStart: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    @Binding var mode: NewProjectMode
    @Binding var prompt: String
    @State private var loadError: String?

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacing) {
            Text(NewProjectWords.title).font(theme.title())
            Text(NewProjectWords.startQuestion).font(theme.body(.semibold))
            choice(.design, NewProjectWords.designChoice, NewProjectWords.designChoiceNote)
            choice(.skeleton, NewProjectWords.skeletonChoice, NewProjectWords.skeletonChoiceNote)
            if mode == .design {
                ZStack(alignment: .topLeading) {
                    TextEditor(text: $prompt)
                        .font(theme.body())
                        .scrollContentBackground(.hidden)
                        .padding(theme.spacingSmall)
                        .frame(minHeight: 240, maxHeight: .infinity)
                        .background(RoundedRectangle(cornerRadius: theme.radius).fill(theme.surface))
                        .overlay(RoundedRectangle(cornerRadius: theme.radius).stroke(theme.muted.opacity(0.4), lineWidth: 1))
                        .accessibilityIdentifier("new-project-prompt")
                    if prompt.isEmpty {
                        Text(NewProjectWords.descriptionHint).font(theme.body()).foregroundStyle(theme.muted)
                            .padding(.horizontal, theme.spacingSmall + 5).padding(.vertical, theme.spacingSmall + 8)
                            .allowsHitTesting(false)
                    }
                }
                HStack {
                    Button(NewProjectWords.loadFromFile) { load() }.accessibilityIdentifier("new-project-load")
                    if let e = loadError { Text(e).font(theme.small()).foregroundStyle(theme.attention) }
                }
            } else {
                Spacer(minLength: 0)
            }
            if let e = model.ownerSessionError {
                Text(e).font(theme.small()).foregroundStyle(theme.attention)
            }
            HStack {
                Spacer()
                Button(NewProjectWords.start) { model.startNewProject(prompt: mode == .design ? prompt : "", mode: mode) }
                    .buttonStyle(.borderedProminent)
                    .disabled(!model.canStartNewProject || !NewProjectRules.canStart(mode: mode, prompt: prompt))
                    .accessibilityIdentifier("new-project-start")
            }
        }
        .padding(theme.spacingLarge)
        .frame(maxWidth: mode == .design ? .infinity : 640, maxHeight: .infinity, alignment: .topLeading)
    }

    private func choice(_ m: NewProjectMode, _ title: String, _ note: String) -> some View {
        Button { mode = m } label: {
            HStack(alignment: .top, spacing: theme.spacingSmall) {
                Image(systemName: mode == m ? "largecircle.fill.circle" : "circle")
                VStack(alignment: .leading, spacing: 2) {
                    Text(title).font(theme.body(.semibold))
                    Text(note).font(theme.small()).foregroundStyle(theme.muted)
                }
                Spacer(minLength: 0)
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityIdentifier("new-project-mode:\(m.rawValue)")
    }

    private func load() {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [.plainText, .text, UTType(filenameExtension: "md") ?? .plainText]
        panel.allowsMultipleSelection = false
        guard panel.runModal() == .OK, let url = panel.url else { return }
        do {
            prompt = try String(contentsOf: url, encoding: .utf8)
            loadError = nil
        } catch { loadError = "Could not read \(url.lastPathComponent)." }
    }
}

/// The wizard drawn from a state value, so a test can draw any state.
struct NewProjectContent: View {
    @Environment(\.theme) var theme
    var model: MonitorModel
    var state: NewProjectState
    @State private var showSteps = false
    @State private var editing: (n: Int, task: StarterTask)?

    var body: some View {
        HStack(alignment: .top, spacing: theme.spacingLarge) {
            ChatView(model: model).frame(minWidth: 420)
            ScrollView {
                NewProjectColumn(model: model, state: state, open: { showSteps = true }, edit: { editing = ($0, $1) })
                    .padding(.trailing, theme.spacing)
            }
            .frame(minWidth: 380, idealWidth: 420, maxWidth: 480)
        }
        .font(theme.body())
        .padding(theme.spacingLarge)
        .sheet(isPresented: $showSteps) { NewProjectInstructions(model: model, close: { showSteps = false }) }
        .sheet(isPresented: Binding(get: { editing != nil }, set: { if !$0 { editing = nil } })) {
            if let e = editing { StarterTaskEditSheet(model: model, n: e.n, task: e.task, close: { editing = nil }) }
        }
    }
}

/// The right-hand column: its own view so a test can draw it without the scroll view.
struct NewProjectColumn: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let state: NewProjectState
    var open: () -> Void = {}
    var edit: (Int, StarterTask) -> Void = { _, _ in }

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacingLarge) {
            BriefSection(model: model, brief: state.brief)
            MachinesSection(model: model, state: state)
            SetupSection(state: state, open: open)
            if state.isDesign && state.created == nil {
                SpecificationSection(model: model, state: state)
            }
            CreateSection(model: model, state: state)
            if state.showsPlan {
                NewProjectPlanSection(model: model, state: state)
            }
            if !state.isDesign && !state.tasks.tasks.isEmpty {
                StarterTasksSection(model: model, state: state, edit: edit)
            }
        }
    }
}

private struct SectionBox<Content: View>: View {
    @Environment(\.theme) var theme
    let title: String
    @ViewBuilder var content: () -> Content

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacingSmall) {
            Text(title).font(theme.body(.semibold))
            content()
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityIdentifier("new-project-section:\(title)")
    }
}

struct BriefSection: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let brief: NewProjectBrief

    var body: some View {
        SectionBox(title: NewProjectWords.brief) {
            if brief.fields.isEmpty {
                Text("Filled in as the agent learns what you want.").font(theme.small()).foregroundStyle(theme.muted)
            }
            ForEach(brief.fields) { f in
                HStack(alignment: .firstTextBaseline, spacing: theme.spacingSmall) {
                    Text(f.label).font(theme.small(.semibold)).foregroundStyle(theme.muted).frame(width: 96, alignment: .leading)
                    Text(f.value.isEmpty ? "—" : f.value).font(theme.body()).textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    // The daemon has no direct setter: a field changes by asking the agent, so the pencil
                    // writes the request into the chat composer and focuses it.
                    Button { model.editNewProjectField(f) } label: {
                        Image(systemName: "pencil").padding(4).contentShape(Rectangle())
                    }
                    .buttonStyle(.plain).help("Edit \(f.label.lowercased()): puts a message for the agent in the chat box")
                    .accessibilityIdentifier("new-project-brief:\(f.key):edit")
                }
            }
        }
    }
}

struct VerdictBadge: View {
    @Environment(\.theme) var theme
    let verdict: MachineVerdict

    var body: some View {
        let color = verdict == .buildsAndTests ? theme.ok : (verdict == .buildsOnly ? theme.slow : theme.attention)
        Text(NewProjectWords.verdict(verdict)).font(theme.small(.semibold))
            .padding(.horizontal, theme.spacingSmall)
            .background(Capsule().fill(color.opacity(0.15)))
            .overlay(Capsule().stroke(color, lineWidth: 1))
    }
}

struct MachinesSection: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let state: NewProjectState

    var body: some View {
        SectionBox(title: NewProjectWords.machines) {
            if let a = state.assessment {
                ForEach(a.machines) { m in
                    VStack(alignment: .leading, spacing: 2) {
                        HStack {
                            Text(m.machine).font(theme.body(.semibold))
                            VerdictBadge(verdict: m.verdict)
                        }
                        if !m.why.isEmpty { Text(m.why).font(theme.small()).foregroundStyle(theme.muted) }
                        ForEach(Array(m.missing.enumerated()), id: \.offset) { _, i in
                            Text("Missing: \(i.what)" + (i.how.isEmpty ? "" : " — \(i.how)")).font(theme.small())
                        }
                    }
                    .accessibilityIdentifier("new-project-machine:\(m.machine)")
                }
            } else {
                Text("Not checked yet.").font(theme.small()).foregroundStyle(theme.muted)
            }
            if state.blocked {
                Text(state.blockedReason ?? "No machine can test this project.")
                    .font(theme.small()).foregroundStyle(theme.attention).textSelection(.enabled)
                    .accessibilityIdentifier("new-project-blocked")
            }
            Button(NewProjectWords.recheck) { model.assessNewProject() }
                .disabled(state.assessing || state.session == nil)
                .accessibilityIdentifier("new-project-recheck")
        }
    }
}

struct SetupSection: View {
    @Environment(\.theme) var theme
    let state: NewProjectState
    let open: () -> Void

    var body: some View {
        SectionBox(title: NewProjectWords.setup) {
            if state.steps.steps.isEmpty {
                Text("No steps for you yet.").font(theme.small()).foregroundStyle(theme.muted)
            } else {
                Button(state.steps.label, action: open)
                    .foregroundStyle(state.steps.openCount > 0 ? theme.text : theme.muted)
                    .accessibilityIdentifier("new-project-steps")
                Text(NewProjectWords.checks(passed: state.steps.passedCount, failed: state.steps.failed))
                    .font(theme.small()).foregroundStyle(state.steps.failed > 0 ? theme.attention : theme.muted)
            }
        }
    }
}

struct SpecificationSection: View {
    @Environment(\.theme) var theme
    @Environment(\.dismissWindow) private var dismissWindow
    let model: MonitorModel
    let state: NewProjectState
    @State private var confirmFallBack = false
    @State private var confirmCancel = false

    var body: some View {
        let spec = state.spec ?? NewProjectSpec()
        SectionBox(title: NewProjectWords.specification) {
            Text(NewProjectWords.specState(spec.state)).font(theme.body(.semibold))
                .foregroundStyle(spec.approved ? theme.ok : (spec.state == .blocked ? theme.attention : theme.text))
                .accessibilityIdentifier("new-project-spec-state")
            if let why = spec.why, spec.state == .blocked {
                Text(why).font(theme.small()).foregroundStyle(theme.attention).textSelection(.enabled)
                    .accessibilityIdentifier("new-project-spec-why")
            }
            ForEach(Array(spec.shownProblems.enumerated()), id: \.offset) { _, p in
                HStack(alignment: .firstTextBaseline, spacing: theme.spacingSmall) {
                    Text("•")
                    Text(p).font(theme.small()).textSelection(.enabled)
                }
                .foregroundStyle(theme.slow)
            }
            if spec.state == .proposed, let t = spec.text {
                ScrollView {
                    VStack(alignment: .leading, spacing: theme.spacing / 2) {
                        ForEach(Array(ChatMarkdown.blocks(t).enumerated()), id: \.offset) { _, b in block(b) }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(theme.spacing)
                }
                .frame(minHeight: 160, maxHeight: 280)
                .background(RoundedRectangle(cornerRadius: theme.radius).fill(theme.surface))
                .accessibilityIdentifier("new-project-spec-text")
            }
            HStack {
                Button(NewProjectWords.approveSpec) { model.approveNewProjectSpec() }
                    .buttonStyle(.borderedProminent).disabled(!state.canApproveSpec)
                    .accessibilityIdentifier("new-project-spec-approve")
                Button(NewProjectWords.fallBack) { confirmFallBack = true }
                    .disabled(!state.canFallBack).accessibilityIdentifier("new-project-fallback")
                Button(NewProjectWords.cancelProject) { confirmCancel = true }
                    .disabled(!state.canCancel).accessibilityIdentifier("new-project-cancel")
            }
        }
        .confirmationDialog(NewProjectWords.fallBackConfirm, isPresented: $confirmFallBack) {
            Button(NewProjectWords.fallBack) { model.fallBackNewProject() }
        }
        .confirmationDialog(NewProjectWords.cancelProjectConfirm, isPresented: $confirmCancel) {
            Button(NewProjectWords.cancelProject, role: .destructive) {
                model.cancelNewProject()
                dismissWindow(id: NewProjectWindowID)
            }
        }
    }

    @ViewBuilder private func block(_ b: ChatBlock) -> some View {
        switch b {
        case .heading(let level, let t): md(t, level <= 1 ? theme.title() : theme.body(.semibold))
        case .paragraph(let t): md(t, theme.body())
        case .list(let ordered, let items):
            ForEach(Array(items.enumerated()), id: \.offset) { i, item in
                HStack(alignment: .firstTextBaseline, spacing: theme.spacing / 2) {
                    Text(ordered ? "\(i + 1)." : "•").foregroundStyle(theme.muted)
                    md(item, theme.body())
                }
            }
        case .code(_, let t): Text(t).font(theme.mono()).textSelection(.enabled)
        }
    }

    private func md(_ s: String, _ font: Font) -> some View {
        let a = (try? AttributedString(markdown: s, options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace))) ?? AttributedString(s)
        return Text(a).font(font).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
    }
}

struct NewProjectPlanSection: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let state: NewProjectState

    var body: some View {
        let plan = state.plan ?? NewProjectPlan()
        SectionBox(title: NewProjectWords.plan) {
            if plan.failed {
                Text(plan.why ?? "The planning session failed.").font(theme.small()).foregroundStyle(theme.attention)
                    .textSelection(.enabled).accessibilityIdentifier("new-project-plan-failed")
                Button(NewProjectWords.retryPlanning) { model.retryNewProjectPlan() }
                    .disabled(!state.canRetryPlan).accessibilityIdentifier("new-project-plan-retry")
            } else if plan.tasks.isEmpty {
                Text(NewProjectWords.planning).font(theme.small()).foregroundStyle(theme.muted)
                    .accessibilityIdentifier("new-project-planning")
            }
            if plan.session != nil {
                Button(NewProjectWords.openPlanningChat) { model.openNewProjectPlanChat() }
                    .buttonStyle(.plain).font(theme.small()).foregroundStyle(theme.link)
                    .accessibilityIdentifier("new-project-plan-chat")
            }
            if let first = plan.firstIteration, first.number == 1 {
                Text(first.label).font(theme.small(.semibold)).accessibilityIdentifier("new-project-plan-progress")
            }
            ForEach(plan.milestones) { m in
                VStack(alignment: .leading, spacing: 2) {
                    Text(NewProjectWords.milestone(m.number)).font(theme.body(.semibold))
                    ForEach(m.tasks) { t in
                        HStack(spacing: theme.spacingSmall) {
                            LinkedText(model: model, text: "#\(t.id)", font: theme.small(), color: theme.ok)
                            Text(t.title).font(theme.body()).frame(maxWidth: .infinity, alignment: .leading)
                            if let st = t.state {
                                Text(st.replacingOccurrences(of: "_", with: " ")).font(theme.small())
                                    .foregroundStyle(st == "landed" ? theme.ok : theme.muted)
                            }
                        }
                        .accessibilityIdentifier("new-project-plan-task:\(t.id)")
                    }
                }
            }
        }
    }
}

struct CreateSection: View {
    @Environment(\.theme) var theme
    @Environment(\.openURL) private var openURL
    let model: MonitorModel
    let state: NewProjectState

    var body: some View {
        SectionBox(title: NewProjectWords.create) {
            if let c = state.created {
                Text("Created \(c.project)").font(theme.body(.semibold)).accessibilityIdentifier("new-project-created")
                Text(c.dir).font(theme.mono()).foregroundStyle(theme.muted).textSelection(.enabled)
                if let u = c.url, let url = URL(string: u) {
                    Button(u) { openURL(url) }.buttonStyle(.plain).font(theme.small()).foregroundStyle(theme.link)
                }
                ForEach(Array(c.warnings.enumerated()), id: \.offset) { _, w in
                    Text(w).font(theme.small()).foregroundStyle(theme.attention)
                }
                Button(NewProjectWords.openProject) { model.openNewProject() }
                    .accessibilityIdentifier("new-project-open")
            } else {
                Button(NewProjectWords.create) { model.createNewProject() }
                    .buttonStyle(.borderedProminent).disabled(!state.canCreate)
                    .accessibilityIdentifier("new-project-create")
                if let why = state.createDisabledReason {
                    Text(why).font(theme.small()).foregroundStyle(state.createReasonNeedsOwner ? theme.attention : theme.muted)
                }
            }
            ForEach(Array(state.progress.enumerated()), id: \.offset) { _, p in
                Text(p).font(theme.small()).foregroundStyle(theme.muted)
            }
            if let e = state.error {
                Text(e).font(theme.small()).foregroundStyle(theme.attention).textSelection(.enabled)
                    .accessibilityIdentifier("new-project-error")
            }
        }
    }
}

struct StarterTasksSection: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let state: NewProjectState
    let edit: (Int, StarterTask) -> Void

    @Environment(\.motion) private var motion

    var body: some View {
        SectionBox(title: NewProjectWords.starterTasks) {
            ForEach(Array(state.tasks.tasks.enumerated()), id: \.element.key) { i, t in
                row(i + 1, t)
            }
            if !state.approved.isEmpty {
                LinkedText(model: model, text: "Filed: " + state.approved.map { "#\($0)" }.joined(separator: ", "), font: theme.small(), color: theme.ok)
            }
            HStack {
                Button(NewProjectWords.approveAll) { model.newProject?.selectedTasks = []; model.approveStarterTasks() }
                    .disabled(!state.canApprove)
                    .accessibilityIdentifier("new-project-approve-all")
                Button(NewProjectWords.approveSelected) { model.approveStarterTasks() }
                    .disabled(!state.canApprove || state.selectedTasks.isEmpty)
                    .accessibilityIdentifier("new-project-approve-selected")
            }
            if state.created == nil {
                Text("Create the project first; then approve.").font(theme.small()).foregroundStyle(theme.muted)
            }
        }
    }

    private func row(_ n: Int, _ t: StarterTask) -> some View {
        let open = state.expandedTasks.contains(t.key)
        return VStack(alignment: .leading, spacing: 2) {
            HStack(spacing: theme.spacingSmall) {
                Button { model.newProject?.toggleSelected(t.key) } label: {
                    Image(systemName: state.selectedTasks.contains(t.key) ? "checkmark.square.fill" : "square")
                }
                .buttonStyle(.plain).disabled(t.filed != nil)
                Button { motion.run(motion.normal) { model.newProject?.toggleExpanded(t.key) } } label: {
                    HStack(spacing: 4) {
                        DisclosureChevron(open: open).font(theme.small())
                        Text("\(n). \(t.title)").font(theme.body(.semibold)).multilineTextAlignment(.leading)
                    }
                }
                .buttonStyle(.plain)
                Spacer(minLength: 0)
                if let f = t.filed {
                    LinkedText(model: model, text: "#\(f)", font: theme.small(), color: theme.ok)
                } else {
                    Button("Edit") { edit(n, t) }.accessibilityIdentifier("new-project-task:\(n):edit")
                    Button("Remove") { model.removeStarterTask(n) }.accessibilityIdentifier("new-project-task:\(n):remove")
                }
            }
            if open {
                Text(t.body).font(theme.small()).foregroundStyle(theme.muted).textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .transition(.opacity)
            }
        }
        .clipped()
        .padding(.leading, CGFloat(state.tasks.depth(of: t)) * theme.spacingLarge)
        .accessibilityIdentifier("new-project-task:\(n)")
    }
}

struct StarterTaskEditSheet: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let n: Int
    let task: StarterTask
    let close: () -> Void
    @State private var title = ""
    @State private var text = ""

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacing) {
            Text("Edit task \(n)").font(theme.title())
            TextField("Title", text: $title).textFieldStyle(.roundedBorder)
            TextEditor(text: $text).font(theme.mono()).frame(minHeight: 220)
            HStack {
                Spacer()
                Button("Cancel", action: close).keyboardShortcut(.cancelAction)
                Button("Save") { model.editStarterTask(n, title: title, body: text); close() }
                    .buttonStyle(.borderedProminent)
                    .disabled(title.trimmingCharacters(in: .whitespaces).isEmpty || text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .padding(theme.spacingLarge)
        .frame(minWidth: 560, minHeight: 400)
        .onAppear { title = task.title; text = task.body }
    }
}

/// The Instructions dialog for the session's own steps: the same sections as `InstructionsDialog`
/// (machine badge, directory, command with Copy, why, expect), plus the step's page and the last
/// result of its check. The chat below is the window's own: it writes to the New Project session.
struct NewProjectInstructions: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let close: () -> Void

    private var state: NewProjectState { model.newProject ?? NewProjectState() }

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacing) {
            Text(state.steps.label).font(theme.title())
            if !state.steps.why.isEmpty { Text(state.steps.why).font(theme.body()).foregroundStyle(theme.muted) }
            if state.stepsRevised {
                Text("revised (version \(state.steps.version))").font(theme.small(.semibold)).foregroundStyle(theme.attention)
                    .accessibilityIdentifier("instructions-revised")
            }
            Text(NewProjectWords.secretNote).font(theme.small()).foregroundStyle(theme.muted)
            ScrollView {
                VStack(alignment: .leading, spacing: theme.spacing) {
                    ForEach(state.steps.steps) { NewProjectStepView(model: model, step: $0) }
                    Divider()
                    ChatView(model: model).frame(minHeight: 260)
                }
            }
            if let e = state.error { Text(e).font(theme.small()).foregroundStyle(theme.attention) }
            HStack {
                Text(NewProjectWords.checks(passed: state.steps.passedCount, failed: state.steps.failed))
                    .font(theme.small()).foregroundStyle(theme.muted)
                Spacer()
                Button("Close", action: close).keyboardShortcut(.cancelAction).accessibilityIdentifier("instructions-close")
            }
        }
        .padding(theme.spacingLarge)
        .frame(minWidth: 640, minHeight: 600)
        .accessibilityIdentifier("instructions-dialog")
    }
}

struct NewProjectStepView: View {
    @Environment(\.theme) var theme
    @Environment(\.openURL) private var openURL
    let model: MonitorModel
    let step: NewProjectStep

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacingSmall) {
            HStack(spacing: theme.spacingSmall) {
                Text("Step \(step.n)").font(theme.body(.semibold))
                Text(OwnerStepsRules.hostName(step.host)).font(theme.small(.semibold))
                    .padding(.horizontal, theme.spacingSmall)
                    .background(Capsule().fill(theme.attentionTint))
                    .overlay(Capsule().stroke(theme.attention, lineWidth: 1))
            }
            if !step.dir.isEmpty { Text("in \(step.dir)").font(theme.mono()).foregroundStyle(theme.muted).textSelection(.enabled) }
            if !step.run.isEmpty {
                Text(step.run).font(theme.mono()).textSelection(.enabled)
                    .padding(theme.spacingSmall).frame(maxWidth: .infinity, alignment: .leading)
                    .background(RoundedRectangle(cornerRadius: theme.radius).fill(theme.surface))
                Button("Copy") { (model.copier ?? copyToPasteboard)(step.run) }
            }
            if !step.url.isEmpty, let u = URL(string: step.url) {
                Button("Open in browser") { openURL(u) }.accessibilityIdentifier("new-project-step:\(step.n):open")
            }
            if !step.why.isEmpty { Text(step.why).font(theme.small()).foregroundStyle(theme.muted) }
            if !step.expect.isEmpty { Text("Expect: \(step.expect)").font(theme.small()).foregroundStyle(theme.muted) }
            if step.hasCheck {
                Text("Check: \(step.check)").font(theme.mono()).foregroundStyle(theme.muted)
            }
            if let w = step.checkWords {
                Text(w).font(theme.small(.semibold))
                    .foregroundStyle(step.checkStatus == "ok" ? theme.ok : (step.checkStatus == "failed" ? theme.attention : theme.slow))
                    .textSelection(.enabled)
                    .accessibilityIdentifier("new-project-step:\(step.n):check")
            }
            HStack(spacing: theme.spacing) {
                Button("Done") { model.markNewProjectStep(step.n, state: "done") }
                    .buttonStyle(.borderedProminent).accessibilityIdentifier("new-project-step:\(step.n):done")
                Button("Skip") { model.markNewProjectStep(step.n, state: "skipped") }
                    .accessibilityIdentifier("new-project-step:\(step.n):skip")
                if step.state != "pending" {
                    Text(step.state).font(theme.small()).foregroundStyle(theme.muted)
                }
            }
        }
        .padding(theme.spacing)
        .background(RoundedRectangle(cornerRadius: theme.radius).fill(theme.attentionTint.opacity(0.4)))
        .accessibilityIdentifier("new-project-step:\(step.n)")
    }
}
#endif
