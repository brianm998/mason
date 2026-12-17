// SPDX-License-Identifier: GPL-3.0-or-later

#if canImport(AppKit)
import AppKit
#endif
import MonitorCore
import SwiftUI

/// "before [-] value [+] after": the minus and plus step the number, and a click (a tap on the
/// phone) on the number turns it into a text field holding the current value, selected. Return or
/// leaving the field sends the number once; Escape puts the label back. A value out of range or
/// not a number is not sent: the field stays open and the range shows under it. While a save is
/// pending the control stays enabled and shows the new number at once; the owner's value comes
/// back when the daemon's answer carries a different one (or when `answers` changes).
struct NumberEntry: View {
    @Environment(\.theme) var theme
    let before: String
    let after: String
    let unit: String
    let value: Int
    let range: ClosedRange<Int>
    let step: Int
    let id: String
    let decreaseID: String?
    let increaseID: String?
    let enabled: Bool
    let answers: Int
    let set: (Int) -> Void

    @State private var editing: Bool
    @State private var text: String
    @State private var invalid: String?
    @State private var pending: Int?
    @FocusState private var focused: Bool

    init(before: String = "", after: String = "", unit: String = "", value: Int, range: ClosedRange<Int>, step: Int = 1,
         id: String, decreaseID: String? = nil, increaseID: String? = nil, enabled: Bool = true, answers: Int = 0,
         editing: Bool = false, set: @escaping (Int) -> Void) {
        self.before = before; self.after = after; self.unit = unit; self.value = value; self.range = range
        self.step = step; self.id = id; self.decreaseID = decreaseID; self.increaseID = increaseID
        self.enabled = enabled; self.answers = answers; self.set = set
        _editing = State(initialValue: editing)
        _text = State(initialValue: String(value))
        _invalid = State(initialValue: nil)
        _pending = State(initialValue: nil)
    }

    static func valueID(_ id: String) -> String { "\(id):value" }
    static func fieldID(_ id: String) -> String { "\(id):field" }
    static func hintID(_ id: String) -> String { "\(id):hint" }

    private var shown: Int { pending ?? value }

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack(spacing: theme.spacing) {
                if !before.isEmpty { Text(before) }
                Button { stepBy(-step) } label: { Image(systemName: "minus") }.touchTarget()
                    .disabled(!enabled || shown <= range.lowerBound)
                    .accessibilityIdentifier(decreaseID ?? "\(id):decrease")
                valueView
                Button { stepBy(step) } label: { Image(systemName: "plus") }.touchTarget()
                    .disabled(!enabled || shown >= range.upperBound)
                    .accessibilityIdentifier(increaseID ?? "\(id):increase")
                if !after.isEmpty { Text(after) }
            }
            .font(theme.body())
            .buttonStyle(.bordered)
            .accessibilityElement(children: .contain)
            .accessibilityIdentifier(id)
            if let h = invalid {
                Text(h).font(theme.small()).foregroundStyle(theme.attention)
                    .accessibilityIdentifier(Self.hintID(id))
            }
        }
        .onChange(of: value) { _, _ in pending = nil }
        .onChange(of: answers) { _, _ in pending = nil }
    }

    @ViewBuilder private var valueView: some View {
        if editing {
            TextField("", text: $text)
                .textFieldStyle(.roundedBorder)
                .frame(width: 72)
                .focused($focused)
                .onSubmit { commitText() }
                .onChange(of: focused) { _, now in if !now && editing { commitText() } }
                #if os(iOS)
                .keyboardType(.numberPad)
                #endif
                #if canImport(AppKit)
                .onExitCommand { cancel() }
                #endif
                .accessibilityIdentifier(Self.fieldID(id))
                .onAppear { focus() }
            if !unit.isEmpty { Text(unit) }
        } else {
            Text("\(shown)\(unit)").font(theme.body(.semibold))
                .contentShape(Rectangle())
                .onTapGesture { begin() }
                #if canImport(AppKit)
                .onHover { inside in if inside && enabled { NSCursor.iBeam.set() } else { NSCursor.arrow.set() } }
                #endif
                .accessibilityAddTraits(.isButton)
                .accessibilityIdentifier(Self.valueID(id))
        }
    }

    private func begin() {
        guard enabled else { return }
        text = String(shown)
        invalid = nil
        editing = true
    }

    private func focus() {
        focused = true
        #if canImport(AppKit)
        DispatchQueue.main.async { NSApp.sendAction(#selector(NSText.selectAll(_:)), to: nil, from: nil) }
        #endif
    }

    private func cancel() {
        editing = false
        invalid = nil
    }

    private func commitText() {
        switch NumberEntryRule.parse(text, range: range) {
        case .invalid(let hint):
            invalid = hint
        case .value(let n):
            editing = false
            invalid = nil
            send(n)
        }
    }

    private func stepBy(_ d: Int) { send(min(max(shown + d, range.lowerBound), range.upperBound)) }

    private func send(_ n: Int) {
        guard !(n == value && pending == nil) else { return }
        pending = n
        set(n)
    }
}
