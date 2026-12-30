// SPDX-License-Identifier: GPL-3.0-or-later

import MonitorCore
import SwiftUI

/// Settings (s430): proposal policy, notification routes with a Test button, schedules with
/// Run now, and the tracker. Every control sends one small change to the daemon, which writes
/// it to the file and applies it without a restart. A secret is never shown or typed here.
struct SettingsPage: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    /// The phone: one column, tighter padding (the sections are the same).
    var compact = false

    var body: some View {
        RestoringScroll(model: model, ready: model.settings != nil) {
            VStack(alignment: .leading, spacing: theme.spacingLarge) {
                Text("Settings").font(theme.title())
                // Always drawn, so a save clearing and then setting the notice never moves what is below.
                Text(model.settingsNotice ?? " ").font(theme.body()).foregroundStyle(theme.muted)
                    .frame(minHeight: 20, alignment: .topLeading)
                    .accessibilityIdentifier("settings:notice")
                AgentSessionsSection(model: model)
                review()
                if let s = model.settings {
                    proposals(s)
                    schedules(s)
                    tracker(s)
                    placement(s)
                    inFlight(s)
                    TestGroupsSection(model: model, snapshot: s)
                    approvals()
                } else {
                    Text("Loading the project's settings.").font(theme.body()).foregroundStyle(theme.muted)
                }
                if let n = model.notifySettings { routes(n) }
                DevicesSection(model: model)
            }.padding(compact ? theme.spacing : theme.spacingLarge)
        }
        .onAppear { model.loadDevices(); model.refreshStandingApprovals() }
        // Once when the page appears, and again whenever the connection comes back while it is shown.
        .task(id: model.connected) { if model.connected { model.loadSettings() } }
    }

    func review() -> some View {
        section("Pipeline review", theme: theme) {
            if let r = model.reviewSettings {
                ReviewSectionBody(model: model, review: r,
                                  change: { model.changeReviewSetting($0) },
                                  runNow: { model.runReview() })
            } else {
                Text("Loading the pipeline review.").font(theme.body()).foregroundStyle(theme.muted)
            }
        }
    }

    /// A number the daemon keeps: minus, plus and a number to click and type over (`NumberEntry`).
    func number(_ before: String, _ after: String = "", unit: String = "", enabled: Bool = true, value: Int, range: ClosedRange<Int>,
                step: Int = 1, id: String, set: @escaping (Int) -> Void) -> some View {
        NumberEntry(before: before, after: after, unit: unit, value: value, range: range, step: step, id: id, enabled: enabled,
                    answers: model.settingsAnswers, set: set)
    }

    func choice(_ title: String, _ id: String, value: String, options: [String], _ pick: @escaping (String) -> Void) -> some View {
        Picker(title, selection: Binding(get: { value }, set: pick)) {
            ForEach(options, id: \.self) { Text($0).tag($0) }
        }
        .font(theme.body())
        .accessibilityIdentifier(id)
    }

    func proposals(_ s: SettingsSnapshot) -> some View {
        section("Proposal policy (\(s.project))", theme: theme) {
            ForEach(SettingsSnapshot.dispositionKeys, id: \.self) { k in
                choice(k, "settings:\(k)", value: s.dispositions[k] ?? "proposed", options: SettingsSnapshot.dispositions) {
                    model.changeProjectSetting(SettingsPayload.disposition(key: k, value: $0))
                }
            }
            Text("Introspection findings, by severity and cost").font(theme.small()).foregroundStyle(theme.muted)
            ForEach(SettingsSnapshot.introspectionKeys, id: \.self) { k in
                choice(k, "settings:introspection:\(k)", value: s.introspection[k] ?? "proposed", options: SettingsSnapshot.dispositions) {
                    model.changeProjectSetting(SettingsPayload.introspection(key: k, value: $0))
                }
            }
            number("At most", "per task", value: s.perTask, range: 1...50, id: "settings:per-task") { model.changeProjectSetting(SettingsPayload.cap(key: "per_task", value: $0)) }
            number("At most", "per day", value: s.perDay, range: 1...500, id: "settings:per-day") { model.changeProjectSetting(SettingsPayload.cap(key: "per_day", value: $0)) }
        }
    }

    func schedules(_ s: SettingsSnapshot) -> some View {
        section("Recurring jobs", theme: theme) {
            if s.schedules.isEmpty { Text("None. Add one to the project file.").font(theme.body()).foregroundStyle(theme.muted) }
            ForEach(s.schedules, id: \.name) { j in
                ScheduleRow(model: model, job: j)
            }
        }
    }

    func tracker(_ s: SettingsSnapshot) -> some View {
        section("Issue tracker", theme: theme) {
            if let t = s.tracker {
                number("Look every", unit: " s", value: t.intervalS, range: 5...3600, step: 5, id: "settings:tracker:interval") { model.changeProjectSetting(SettingsPayload.tracker(key: "interval_s", value: $0)) }
                choice("import as", "settings:tracker:import_as", value: t.importAs, options: SettingsSnapshot.dispositions) {
                    model.changeProjectSetting(SettingsPayload.tracker(key: "import_as", value: $0))
                }
                Toggle("Only issues with the label \"\(t.label)\"", isOn: Binding(get: { t.requireLabel }, set: { model.changeProjectSetting(SettingsPayload.tracker(key: "require_label", value: $0)) }))
                    .font(theme.body())
                if !t.token.isEmpty { Text("Token: \(t.token)").font(theme.small()).foregroundStyle(theme.muted) }
            } else {
                Text("No tracker is configured for this project.").font(theme.body()).foregroundStyle(theme.muted)
            }
        }
    }

    func placement(_ s: SettingsSnapshot) -> some View {
        section("Where runs go", theme: theme) {
            if let r = model.remoteSettings {
                RemotePlacementBody(remote: r, project: s.project,
                                    pickGlobal: { model.changeGlobalMode($0) },
                                    pickProject: { model.changeProjectMode($0) })
            } else {
                Text("Loading where runs go.").font(theme.body()).foregroundStyle(theme.muted)
            }
            NodeAcceptToggle(model: model)
            NodesPoller(model: model)
        }
    }

    /// Work in progress (#2839): the project's in-flight cap and what it counts.
    func inFlight(_ s: SettingsSnapshot) -> some View {
        section("Work in progress", theme: theme) {
            if let f = s.inFlight {
                let n = f.cap ?? 20
                Toggle("No cap", isOn: Binding(get: { f.cap == nil },
                    set: { model.changeProjectSetting(SettingsPayload.inFlightCap($0 ? nil : max(1, min(200, f.takingSlots > 0 ? f.takingSlots : 20)))) }))
                    .font(theme.body())
                    .accessibilityIdentifier("settings:in-flight:none")
                if f.cap != nil {
                    number("At most", "tasks in flight", value: n, range: 1...200, id: "settings:in-flight:cap") { model.changeProjectSetting(SettingsPayload.inFlightCap($0)) }
                }
                Text(f.line).font(theme.body()).foregroundStyle(theme.muted)
                    .accessibilityIdentifier("settings:in-flight:line")
            } else {
                Text("This daemon does not report the in-flight cap.").font(theme.body()).foregroundStyle(theme.muted)
            }
        }
        .id("settings:in-flight")
    }

    /// Standing approvals of protected-file changes (#2497): who set each, when it ends, Turn off.
    func approvals() -> some View {
        section("Approvals", theme: theme) {
            if let n = model.standingNotice {
                Text(n).font(theme.body()).foregroundStyle(theme.attention)
                    .accessibilityIdentifier("settings:approvals:notice")
            }
            if model.standingApprovals.isEmpty {
                Text("No standing approval is on: changes to MASON's own rules ask you each time.")
                    .font(theme.body()).foregroundStyle(theme.muted)
                    .accessibilityIdentifier("settings:approvals:none")
            }
            TimelineView(.periodic(from: .now, by: 30)) { _ in
                ForEach(model.standingApprovals, id: \.project) { g in
                    StandingRow(model: model, grant: g, nowMs: model.daemonNow())
                }
            }
        }
    }

    func routes(_ n: NotifySettings) -> some View {
        section("Notifications", theme: theme) {
            ForEach(n.routes, id: \.condition) { r in
                VStack(alignment: .leading, spacing: theme.spacingSmall) {
                    Text(r.condition).font(theme.body(.semibold))
                    HStack(spacing: theme.spacing) {
                        ForEach(n.channels, id: \.self) { ch in
                            Toggle(ch, isOn: Binding(
                                get: { n.sends(r.condition, to: ch) },
                                set: { model.changeNotifySetting(SettingsPayload.route(condition: r.condition, channel: ch, delay: $0 ? "0" : nil)) }))
                                .toggleStyle(.checkbox).font(theme.small())
                                .accessibilityIdentifier("settings:route:\(r.condition):\(ch)")
                        }
                    }
                }
            }
            HStack(spacing: theme.spacing) {
                ForEach(n.channels.filter { $0 != "monitor" }, id: \.self) { ch in
                    Button("Test \(ch)") { model.testNotification(channel: ch) }
                        .accessibilityIdentifier("settings:test:\(ch)")
                }
            }
        }
    }
}

struct ScheduleRow: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let job: SettingsSnapshot.Schedule
    @State private var every = ""

    var body: some View {
        HStack(spacing: theme.spacing) {
            Text("\(job.name) (\(job.kind))").font(theme.body())
            TextField("every", text: $every)
                .onSubmit { model.changeProjectSetting(SettingsPayload.schedule(name: job.name, every: every)) }
                .frame(width: 90)
                .accessibilityIdentifier("settings:every:\(job.name)")
            let runLabel = model.pendingLabel(path: "/schedules/run")
            Button(runLabel ?? "Run now") { model.runSchedule(job.name) }
                .disabled(runLabel != nil)
                .accessibilityIdentifier("settings:run:\(job.name)")
        }
        .onAppear { every = job.every }
    }
}

/// The body of the "Pipeline review" section (s1093): on or off, the time, how often, the last
/// run with its proposals, the next run and Run now.
struct ReviewSectionBody: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let review: ReviewSettings
    let change: (String) -> Void
    let runNow: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacingSmall) {
            Toggle("Review the pipeline", isOn: Binding(get: { review.enabled }, set: { change(SettingsPayload.reviewEnabled($0)) }))
                .font(theme.body())
                .accessibilityIdentifier("settings:review:enabled")
            DatePicker("At", selection: Binding(
                get: { ReviewSettings.date(at: review.at) },
                set: { picked in
                    let at = ReviewSettings.timeText(picked)
                    if at != review.at { change(SettingsPayload.reviewAt(at)) }
                }), displayedComponents: .hourAndMinute)
                .font(theme.body())
                .disabled(!review.enabled)
                .accessibilityIdentifier("settings:review:at")
            NumberEntry(before: "Every", after: review.everyDays == 1 ? "day" : "days", value: review.everyDays, range: 1...30,
                        id: "settings:review:every", enabled: review.enabled, answers: model.settingsAnswers) { change(SettingsPayload.reviewEvery(days: $0)) }
            HStack(spacing: theme.spacing) {
                ForEach(ReviewSettings.presets, id: \.days) { p in
                    Button(p.name) { change(SettingsPayload.reviewEvery(days: p.days)) }
                        .disabled(!review.enabled || review.everyDays == p.days)
                        .accessibilityIdentifier("settings:review:\(p.name.lowercased())")
                }
            }
            if let p = review.problem { Text(p).font(theme.small()).foregroundStyle(theme.muted) }
            if let t = review.lastTask {
                LinkedText(model: model, text: "Last run: \(review.lastAt ?? "") (#\(t))", font: theme.body())
                LinkedText(model: model, text: review.filedText, font: theme.body())
                Text(review.lastSummary).font(theme.small()).foregroundStyle(theme.muted)
            } else {
                Text("Last run: none yet").font(theme.body()).foregroundStyle(theme.muted)
            }
            LinkedText(model: model, text: review.nextText, font: theme.body())
            Button("Run now", action: runNow)
                .disabled(review.runningTask != nil || review.project.isEmpty)
                .accessibilityIdentifier("settings:review:run")
            Text(ReviewSettings.explanation).font(theme.small()).foregroundStyle(theme.muted)
        }
    }
}

/// The body of the "Where runs go" section (#891): the global mode and the project's.
struct RemotePlacementBody: View {
    @Environment(\.theme) var theme
    let remote: RemoteSettings
    let project: String
    let pickGlobal: (String) -> Void
    let pickProject: (String) -> Void

    private func choice(_ title: String, _ id: String, value: String, enabled: Bool, _ pick: @escaping (String) -> Void) -> some View {
        Picker(title, selection: Binding(get: { value }, set: pick)) {
            ForEach(RemoteSettings.modes, id: \.self) { Text($0).tag($0) }
        }
        .font(theme.body())
        .disabled(!enabled)
        .accessibilityIdentifier(id)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacingSmall) {
            choice("All of MASON", "settings:remote:global", value: remote.mode, enabled: true, pickGlobal)
            if let p = remote.problem { Text(p).font(theme.small()).foregroundStyle(theme.muted) }
            if let c = remote.changedText { Text(c).font(theme.small()).foregroundStyle(theme.muted) }
            if let p = remote.project(project) {
                choice(project, "settings:remote:project", value: p.mode, enabled: true, pickProject)
                Text(p.sourceText).font(theme.small()).foregroundStyle(theme.muted)
                if !p.runsOn.isEmpty { Text("GitHub runner: \(p.runsOn)").font(theme.small()).foregroundStyle(theme.muted) }
            }
            Text(RemoteSettings.explanation).font(theme.small()).foregroundStyle(theme.muted)
        }
    }
}
