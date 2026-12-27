// SPDX-License-Identifier: GPL-3.0-or-later

import MonitorCore
import SwiftUI

/// The project settings' "Test groups" section (docs/test-groups.md): the groups as saved, or the
/// draft being edited. Edits change the draft only; Save sends them as one change.
struct TestGroupsSection: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let snapshot: SettingsSnapshot

    var body: some View {
        section("Test groups", theme: theme) {
            if let saved = snapshot.testGroups {
                content(saved)
            } else {
                Text("This daemon does not report test groups.").font(theme.body()).foregroundStyle(theme.muted)
            }
        }
        .id("settings:test-groups")
    }

    @ViewBuilder private func content(_ saved: TestGroups) -> some View {
        let canEdit = model.canEditTestGroups
        let draft = model.activeTestGroupsDraft ?? TestGroupsDraft(saved)
        let dirty = draft != TestGroupsDraft(saved)
        VStack(alignment: .leading, spacing: theme.spacing) {
            if !canEdit { note(TestGroups.ownerOnlyText) }
            if draft.rows.isEmpty {
                if saved.groups.isEmpty {
                    Text(TestGroups.noGroupsText).font(theme.body())
                    if canEdit {
                        Button("Set up three groups") { model.presetTestGroups() }
                            .accessibilityIdentifier("settings:test-groups:preset")
                        note("Under 1 s, 1 to 20 s and over 20 s. Nothing changes until you save.")
                    }
                } else {
                    Text(TestGroups.offDraftText).font(theme.body())
                }
            } else {
                ForEach(draft.rows) { row in card(row, draft: draft, saved: saved, canEdit: canEdit) }
                note(TestGroups.nightlyReason)
                note(draft.landingText)
                if !saved.groups.isEmpty {
                    if dirty { note(TestGroups.countsText) }
                    Text(saved.unmeasuredText).font(theme.body()).foregroundStyle(theme.muted)
                        .accessibilityIdentifier("settings:test-groups:unmeasured")
                }
            }
            if let e = model.testGroupsError {
                Text(e).font(theme.body()).foregroundStyle(theme.attention)
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityIdentifier("settings:test-groups:refused")
            }
            if canEdit { buttons(draft, saved: saved, dirty: dirty) }
        }
        .alert("Save this change?", isPresented: Binding(
            get: { model.testGroupsAsk != nil },
            set: { if !$0 { model.testGroupsAsk = nil } })) {
            Button("Save") { model.saveTestGroups(confirmed: true) }
            Button("Keep editing", role: .cancel) {}
        } message: {
            Text(model.testGroupsAsk ?? "")
        }
    }

    private func buttons(_ draft: TestGroupsDraft, saved: TestGroups, dirty: Bool) -> some View {
        WrapLayout(spacing: theme.spacing) {
            if !draft.rows.isEmpty {
                Button("Add group") { model.editTestGroups { $0.add() } }
                    .accessibilityIdentifier("settings:test-groups:add")
                Button("Turn groups off") { model.editTestGroups { $0.rows = [] } }
                    .accessibilityIdentifier("settings:test-groups:off")
            }
            if dirty {
                Button("Save") { model.saveTestGroups() }
                    .buttonStyle(.borderedProminent)
                    .disabled(!draft.isValid || model.testGroupsSaving)
                    .accessibilityIdentifier("settings:test-groups:save")
                Button("Cancel") { model.cancelTestGroups() }
                    .disabled(model.testGroupsSaving)
                    .accessibilityIdentifier("settings:test-groups:cancel")
            }
        }
    }

    private func note(_ text: String) -> some View {
        Text(text).font(theme.small()).foregroundStyle(theme.muted).fixedSize(horizontal: false, vertical: true)
    }

    private func problem(_ text: String?) -> some View {
        Group {
            if let text {
                Text(text).font(theme.small()).foregroundStyle(theme.attention).fixedSize(horizontal: false, vertical: true)
            }
        }
    }

    private func field<V>(_ id: Int, _ path: WritableKeyPath<TestGroupsDraft.Row, V>, _ row: TestGroupsDraft.Row) -> Binding<V> {
        Binding(get: { row[keyPath: path] }, set: { v in
            model.editTestGroups { d in
                if let i = d.rows.firstIndex(where: { $0.id == id }) { d.rows[i][keyPath: path] = v }
            }
        })
    }

    private func card(_ row: TestGroupsDraft.Row, draft: TestGroupsDraft, saved: TestGroups, canEdit: Bool) -> some View {
        let id = row.id
        return VStack(alignment: .leading, spacing: theme.spacingSmall) {
            HStack(alignment: .firstTextBaseline, spacing: theme.spacing) {
                Text("\(row.name.isEmpty ? "New group" : row.name): \(draft.rangeText(id))")
                    .font(theme.body(.semibold)).fixedSize(horizontal: false, vertical: true)
                Spacer(minLength: 0)
                if canEdit {
                    Button("Remove") { model.editTestGroups { $0.remove(id) } }
                        .accessibilityIdentifier("settings:test-groups:\(id):remove")
                }
            }
            HStack(spacing: theme.spacing) {
                Text("Name").font(theme.body())
                TextField("Name", text: field(id, \.name, row))
                    .textFieldStyle(.roundedBorder).font(theme.body()).frame(maxWidth: 200)
                    .disabled(!canEdit)
                    .accessibilityIdentifier("settings:test-groups:\(id):name")
            }
            problem(draft.error(id, .name))
            if !draft.isLast(id) {
                HStack(spacing: theme.spacing) {
                    Text("Up to").font(theme.body())
                    TextField("seconds", text: field(id, \.upTo, row))
                        .textFieldStyle(.roundedBorder).font(theme.body()).frame(width: 80)
                        .disabled(!canEdit)
                        .accessibilityIdentifier("settings:test-groups:\(id):border")
                    Text("seconds").font(theme.body())
                }
                problem(draft.error(id, .border))
            }
            WrapLayout(spacing: theme.spacing) {
                Text("Runs in").font(theme.body())
                step("Develop", field(id, \.develop, row), "develop", id: id, enabled: canEdit)
                step("Testing", field(id, \.testing, row), "testing", id: id, enabled: canEdit)
                step("Landing", field(id, \.landing, row), "landing", id: id, enabled: canEdit)
                step("Nightly", .constant(true), "nightly", id: id, enabled: false)
            }
            // Label and control on one line, else the control under it; both start at the left edge.
            // (A picker's own label is centred in the frame.)
            ViewThatFits(in: .horizontal) {
                HStack(spacing: theme.spacing) { failure(row, paired: saved.paired, canEdit: canEdit) }
                VStack(alignment: .leading, spacing: theme.spacingSmall) { failure(row, paired: saved.paired, canEdit: canEdit) }
            }
            if saved.paired && canEdit { note(TestGroups.localOnlyText) }
            if saved.groups.contains(where: { $0.name == row.name }) {
                Text(saved.summaryText(row.name)).font(theme.body())
                    .accessibilityIdentifier("settings:test-groups:\(id):count")
                if let suites = saved.suites[row.name], !suites.isEmpty {
                    DisclosureGroup("Time per suite") {
                        VStack(alignment: .leading, spacing: 2) {
                            ForEach(suites, id: \.suite) { s in note(TestGroups.suiteText(s)) }
                        }.frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .font(theme.small())
                }
            } else {
                note("Tests are counted after saving.")
            }
        }
        .padding(theme.spacing)
        .frame(maxWidth: 560, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: theme.radius).fill(theme.surface))
        .overlay(RoundedRectangle(cornerRadius: theme.radius).stroke(theme.border))
    }

    @ViewBuilder private func failure(_ row: TestGroupsDraft.Row, paired: Bool, canEdit: Bool) -> some View {
        Text("A failing test").font(theme.body())
        Picker("A failing test", selection: field(row.id, \.warnOnly, row)) {
            Text("Stops work").tag(false)
            Text("Warning only").tag(true)
        }
        .pickerStyle(.segmented).labelsHidden().font(theme.body()).fixedSize()
        .disabled(!canEdit || paired)
        .accessibilityIdentifier("settings:test-groups:\(row.id):failure")
    }

    private func step(_ title: String, _ on: Binding<Bool>, _ key: String, id: Int, enabled: Bool) -> some View {
        Toggle(title, isOn: on)
            .toggleStyle(.checkbox).font(theme.body()).fixedSize()
            .disabled(!enabled)
            .accessibilityIdentifier("settings:test-groups:\(id):\(key)")
    }
}
