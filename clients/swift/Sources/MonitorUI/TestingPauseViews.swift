// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import MonitorCore
import SwiftUI
#if canImport(AppKit)
import AppKit
#endif

/// The Testing pause button of a project (#2815): owner devices only, and where the daemon offers
/// it (`offer_testing_pause`) or, with `always`, whenever no pause is on. It opens the dialog.
struct TestingPauseButton: View {
    let model: MonitorModel
    let project: String
    var always = false

    var body: some View {
        if let c = model.landingCard(project), model.canTestingPause(c, always: always) {
            Button("Testing pause") { model.askTestingPause(project: project) }
                .accessibilityIdentifier("testing-pause:\(project)")
                .help(c.offerReason.isEmpty ? "Land with only lint and build checks" : c.offerReason)
        }
    }
}

/// One banner per paused project, with End the testing pause (confirmed first, owner only).
struct TestingPauseBanners: View {
    let model: MonitorModel
    @Environment(\.theme) private var theme

    var body: some View {
        ForEach(model.testingPauseBanners, id: \.project) { b in
            TestingPauseBanner(text: b.text, project: b.project, canEnd: b.canEnd, end: { model.askEndTestingPause(project: b.project) })
        }
    }
}

/// The banner itself, a plain view so it can be drawn offscreen.
struct TestingPauseBanner: View {
    let text: String
    let project: String
    let canEnd: Bool
    let end: () -> Void
    @Environment(\.theme) private var theme

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: theme.spacing) {
            Text("\(project): \(text)").font(theme.body()).foregroundStyle(theme.attention)
                .fixedSize(horizontal: false, vertical: true)
            if canEnd {
                Button("End the testing pause", action: end)
                    .accessibilityIdentifier("testing-pause-end:\(project)")
            }
        }
        .padding(theme.spacing)
        .accessibilityIdentifier("testing-pause-banner:\(project)")
    }
}

/// Presents the dialogs and the end confirm. Attached by `rootDialogs` only, never by a page.
struct TestingPauseHost: ViewModifier {
    let model: MonitorModel

    func body(content: Content) -> some View {
        content
            .sheet(isPresented: Binding(get: { model.testingPauseAsk != nil }, set: { if !$0 { model.cancelTestingPause() } })) {
                TestingPauseDialogView(
                    dialog: Binding(get: { model.testingPauseAsk ?? TestingPauseDialog(project: "") }, set: { model.testingPauseAsk = $0 }),
                    confirm: { model.confirmTestingPause() }, cancel: { model.cancelTestingPause() })
            }
            .sheet(isPresented: Binding(get: { model.expressAsk != nil }, set: { if !$0 { model.cancelExpress() } })) {
                if let a = model.expressAsk {
                    ExpressDialogView(
                        dialog: Binding(get: { model.expressAsk ?? a }, set: { model.expressAsk = $0 }),
                        pause: { model.expressChooseTestingPause() }, end: { model.expressChooseEndPause() },
                        confirm: { model.confirmExpress() }, cancel: { model.cancelExpress() })
                }
            }
            .sheet(isPresented: Binding(get: { model.resumeTestingAsk != nil }, set: { if !$0 { model.cancelResumeTesting() } })) {
                if let a = model.resumeTestingAsk {
                    ResumeTestingDialogView(dialog: a, confirm: { model.confirmResumeTesting() }, cancel: { model.cancelResumeTesting() })
                }
            }
            .alert(TestingPauseText.endConfirm, isPresented: Binding(get: { model.endTestingPauseAsk != nil }, set: { if !$0 { model.cancelEndTestingPause() } })) {
                Button("End the testing pause") { model.confirmEndTestingPause() }
                Button("Cancel", role: .cancel) { model.cancelEndTestingPause() }
            }
    }
}

/// The land-now question the root is drawing, so a test can see it offscreen, where no alert is
/// presented. One entry per place that draws it.
struct LandNowQuestion: PreferenceKey {
    static var defaultValue: [String] { [] }
    static func reduce(value: inout [String], nextValue: () -> [String]) { value += nextValue() }
}

/// The "Land now?" alert for a task or batch no Express list covers.
struct LandNowHost: ViewModifier {
    let model: MonitorModel

    func body(content: Content) -> some View {
        let question = model.landNowAsk?.confirmText
        content
            .alert(question ?? "", isPresented: Binding(get: { model.landNowAsk != nil }, set: { if !$0 { model.cancelLandNow() } })) {
                Button("Land now") { model.confirmLandNow() }
                Button("Cancel", role: .cancel) { model.cancelLandNow() }
            }
            .transformPreference(LandNowQuestion.self) { if let question { $0.append(question) } }
    }
}

extension View {
    /// The dialogs a menu, swipe or button on any page can ask for. Each root (the Mac window, the
    /// pad and the phone) attaches them once.
    func rootDialogs(_ model: MonitorModel) -> some View {
        modifier(TestingPauseHost(model: model)).modifier(LandNowHost(model: model))
    }
}

/// The dialog: the question, the cost, the options and Confirm / Cancel. A plain view over the
/// dialog model so it can be drawn offscreen.
struct TestingPauseDialogView: View {
    @Binding var dialog: TestingPauseDialog
    let confirm: () -> Void
    let cancel: () -> Void
    @Environment(\.theme) private var theme

    @Environment(\.features) private var features
    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacing) {
            Text(dialog.title).font(theme.title())
            Text(dialog.cost).font(theme.body()).foregroundStyle(theme.attention)
                .fixedSize(horizontal: false, vertical: true)
            if let e = dialog.estimate { Text(e).font(theme.small()).foregroundStyle(theme.muted) }
            ScrollView {
                scrollBody.frame(maxWidth: .infinity, alignment: .leading)
            }
            .frame(minHeight: 160, idealHeight: 360, maxHeight: .infinity)
            .accessibilityIdentifier("testing-pause:scroll")

            if let why = dialog.blocker { Text(why).font(theme.small()).foregroundStyle(theme.muted) }
            HStack {
                Spacer()
                Button("Cancel", role: .cancel, action: cancel).accessibilityIdentifier("testing-pause:cancel")
                Button("Testing pause", action: confirm)
                    .disabled(dialog.blocker != nil)
                    .accessibilityIdentifier("testing-pause:confirm")
            }
        }
        .padding(theme.spacingLarge)
        .frame(minWidth: features.sheetMinimum(420).map { CGFloat($0) }, maxHeight: dialogMaxHeight)
    }

    private var scrollBody: some View {
        VStack(alignment: .leading, spacing: theme.spacing) {
            Text("Scope").font(theme.body(.semibold))
            Picker("Scope", selection: $dialog.scope) {
                ForEach(TestingPauseDialog.scopes, id: \.key) { Text($0.label).tag($0.key) }
            }
            .pickerStyle(.segmented).labelsHidden()
            .accessibilityIdentifier("testing-pause:scope")
            Text(dialog.scopeNote(dialog.scope)).font(theme.small()).foregroundStyle(theme.muted)

            Text("Which tasks").font(theme.body(.semibold))
            ForEach(TestingPauseDialog.sets, id: \.key) { s in
                VStack(alignment: .leading, spacing: 2) {
                    Button {
                        dialog.setKind = s.key
                    } label: {
                        HStack {
                            Image(systemName: dialog.setKind == s.key ? "largecircle.fill.circle" : "circle")
                            Text(s.label)
                            Text(dialog.summary(s.key)).foregroundStyle(theme.muted)
                        }
                    }
                    .buttonStyle(.plain)
                    .accessibilityIdentifier("testing-pause:set:\(s.key)")
                    ForEach(dialog.importantLines(s.key), id: \.self) { line in
                        Text(line).font(theme.small()).foregroundStyle(theme.muted).padding(.leading, 24)
                    }
                }
            }

            HStack {
                Picker("Batch size", selection: $dialog.batchSize) {
                    ForEach(TestingPauseDialog.batchChoices, id: \.self) { Text("\($0)").tag($0) }
                }
                Picker("At most", selection: $dialog.hours) {
                    ForEach(dialog.hourChoices, id: \.self) { Text("\($0) h").tag($0) }
                }
            }
            HStack {
                Image(systemName: "checkmark.square.fill")
                Text(TestingPauseDialog.fullTestLabel)
                Text("(required)").foregroundStyle(theme.muted)
            }
            .font(theme.body())
            .accessibilityIdentifier("testing-pause:full-test")
        }
    }
}

/// The tallest a dialog sheet may be: at most 80% of the screen's height, never below a usable minimum.
var dialogMaxHeight: CGFloat {
    #if canImport(AppKit)
    return max(420, (NSScreen.main?.visibleFrame.height ?? 800) * 0.8)
    #else
    return 800
    #endif
}
