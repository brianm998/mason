// SPDX-License-Identifier: GPL-3.0-or-later

#if canImport(AppKit)
import AppKit
#endif
import MasonProtocol
import MonitorCore
import SwiftUI

/// The LLM Providers screen: a header with the spend policy, one card per account in the owner's
/// priority order (drag to reorder), a + to add one, and the tasks waiting at a provider limit.
struct ProvidersPage: View {
    @Environment(\.theme) var theme
    @Bindable var model: MonitorModel
    var compact = false
    /// Frames of the page's parts in the global space, by id (offscreen fit tests).
    var onProbe: (([String: CGRect]) -> Void)?

    var cards: [ProviderCard] { ProviderCards.ordered(model.usage?.providers ?? [], now: model.daemonNow()) }

    var waits: [ProviderWaitRow] {
        ProviderCards.waits((model.sidebar?.sections ?? []).flatMap(\.rows))
    }

    var body: some View {
        RestoringScroll(model: model) {
            VStack(alignment: .leading, spacing: theme.spacingLarge) {
                ProvidersHeader(model: model, compact: compact, cardCount: cards.count)
                ForEach(waits) { w in
                    ProviderWaitView(model: model, wait: w, compact: compact)
                        .providersProbe("wait:\(w.task)")
                }
                ForEach(cards.filter { !$0.movedText.isEmpty }) { c in
                    ProviderMovedNote(text: c.movedText)
                        .accessibilityIdentifier("providers:moved:\(c.name)")
                        .providersProbe("moved:\(c.name)")
                }
                ProviderCardsLayout(model: model, cards: cards, compact: compact)
                if cards.isEmpty { Text("No providers yet. Press + to add one.").font(theme.body()).foregroundStyle(theme.muted) }
                if let n = model.providerNotice { Text(n).font(theme.body()).foregroundStyle(theme.attention) }
                if let n = model.usage?.note { Text(n).font(theme.body()).foregroundStyle(theme.muted) }
                SessionTotalLine(model: model).providersProbe("stepper")
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(theme.spacingLarge)
        }
        .onPreferenceChange(ProvidersProbe.self) { onProbe?($0) }
        .onAppear { model.refreshProviders() }
        // Cancelled when the page leaves the screen, which stops the asking.
        .task { await model.followProviderLive() }
        .sheet(isPresented: Binding(get: { model.addProvider != nil }, set: { if !$0 { model.closeAddProvider() } })) {
            AddProviderSheet(model: model)
        }
        .modifier(ProviderSettingsPresentation(model: model, compact: compact))
    }
}

struct ProvidersHeader: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    /// The phone: the parts stack and wrap so the header fits the screen's width.
    var compact = false

    private func help(for policy: String) -> String {
        ProviderCards.policyHelp(policy) + "\n\n" + ProviderCards.policyRoutingHelp
    }

    /// How many cards the page shows: the drag hint needs two or more.
    var cardCount = 0

    private var dragHint: some View {
        Text("Drag cards to change their priority").font(theme.small()).foregroundStyle(theme.muted)
            .wraps().accessibilityIdentifier("providers:drag-hint")
    }

    private var addButton: some View {
        Button { model.openAddProvider() } label: { Image(systemName: "plus") }
            .disabled(model.isPending(kind: "providers", name: "add"))
            .accessibilityLabel("Add provider").accessibilityIdentifier("providers:add")
            .providersProbe("add")
    }

    /// The gear in the header's upper right: opens the Provider settings dialog (task #3314).
    private var gearButton: some View {
        Button { model.openProviderSettings() } label: { Image(systemName: "gearshape") }
            .accessibilityLabel("Provider settings").accessibilityIdentifier("providers:gear")
            .providersProbe("gear")
    }

    @ViewBuilder
    private var policyViews: some View {
        if !model.providerPolicy.isEmpty {
            let other = ProviderCards.otherPolicy(model.providerPolicy)
            Text("Policy: \(ProviderCards.policyName(model.providerPolicy))").font(theme.body()).wraps()
                .help(help(for: model.providerPolicy)).accessibilityIdentifier("providers:policy")
                .providersProbe("policy")
            if model.canAct {
                let policyPending = model.pendingLabel(kind: "setting", name: "policy")
                Button(policyPending ?? "Switch to \(ProviderCards.policyName(other).lowercased())") {
                    model.setProviderPolicy(other)
                }.disabled(policyPending != nil).help(help(for: other)).accessibilityIdentifier("providers:policy-switch")
                    .providersProbe("policy-switch")
            }
        }
    }

    var body: some View {
        if compact {
            VStack(alignment: .leading, spacing: theme.spacing) {
                HStack(alignment: .top, spacing: theme.spacing) {
                    VStack(alignment: .leading, spacing: theme.spacingSmall) {
                        Text("LLM Providers").font(theme.title()).wraps().accessibilityIdentifier("providers:title")
                            .providersProbe("title")
                        if model.canAct && cardCount >= 2 { dragHint }
                        if let l = model.pendingLabel(kind: "providers", name: "order") {
                            Text(l).font(theme.small()).foregroundStyle(theme.muted).wraps()
                                .accessibilityIdentifier("providers:order-pending")
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    if model.canAct { addButton }
                    if model.canAct { gearButton }
                }
                policyViews
                if !model.providerRouting.isEmpty { ProvidersRoutingControl(model: model, compact: true) }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        } else {
            HStack(alignment: .firstTextBaseline) {
                Text("LLM Providers").font(theme.title()).fixedSize().accessibilityIdentifier("providers:title")
                    .providersProbe("title")
                // Task 2259: say that the cards can be dragged, right after the title.
                if model.canAct && cardCount >= 2 { dragHint }
                if let l = model.pendingLabel(kind: "providers", name: "order") {
                    Text(l).font(theme.small()).foregroundStyle(theme.muted).accessibilityIdentifier("providers:order-pending")
                }
                Spacer(minLength: theme.spacing)
                policyViews
                if !model.providerRouting.isEmpty { ProvidersRoutingControl(model: model) }
                if model.canAct { addButton }
                if model.canAct { gearButton }
            }
            .providersProbe("header")
        }
    }
}

/// The daemon's sentence on the sessions moved off an account that is out (task 4594).
struct ProviderMovedNote: View {
    @Environment(\.theme) var theme
    let text: String

    var body: some View {
        Text(text).font(theme.body()).foregroundStyle(theme.attention).wraps()
    }
}

/// "Routing: <mode>" and, for owners who can act, a picker of the four modes; hover shows the help.
struct ProvidersRoutingControl: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    var compact = false

    var body: some View {
        let layout = compact ? AnyLayout(VStackLayout(alignment: .leading, spacing: theme.spacingSmall))
            : AnyLayout(HStackLayout(spacing: theme.spacingSmall))
        layout {
            Text("Routing: \(ProviderCards.routingName(model.providerRouting))").font(theme.body()).wraps()
                .help(ProviderCards.routingHelp(model.providerRouting)).accessibilityIdentifier("providers:routing")
            if model.canAct {
                Picker("Routing", selection: Binding(get: { model.providerRouting }, set: { model.setProviderRouting($0) })) {
                    ForEach(ProviderCards.routingModes, id: \.id) { m in Text(m.name).tag(m.id) }
                }
                .labelsHidden().fixedSize().disabled(model.isPending(kind: "setting", name: "routing"))
                .help(ProviderCards.routingHelp(model.providerRouting)).accessibilityIdentifier("providers:routing-picker")
                .providersProbe("routing-picker")
                if let l = model.pendingLabel(kind: "setting", name: "routing") {
                    Text(l).font(theme.small()).foregroundStyle(theme.muted).wraps()
                }
            }
        }
    }
}

/// A task waiting at a provider limit: the wait, and a button to end it on another account.
struct ProviderWaitView: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let wait: ProviderWaitRow
    var compact = false

    /// The refusal to show on the row: the daemon's answer to a click, else the reason it offers no move.
    private var refusal: String? {
        if let r = model.moveRefusals[wait.task], !r.isEmpty { return r }
        return wait.canMove || wait.refusal.isEmpty ? nil : wait.refusal
    }

    private var title: some View {
        VStack(alignment: .leading, spacing: 2) {
            TaskLink(title: "#\(wait.task) \(wait.title)", font: theme.body()) { model.go(.task(wait.task)) }
                .wraps()
            Text(wait.text).font(theme.small()).foregroundStyle(theme.attention).wraps()
            if let r = refusal {
                Text(r).font(theme.small()).foregroundStyle(theme.attention).wraps()
                    .accessibilityIdentifier("providers:move-refusal:\(wait.task)")
            }
        }
    }

    @ViewBuilder
    private var move: some View {
        if model.canAct {
            let movePending = model.pendingLabel(kind: "provider-move", name: String(wait.task))
            Button(movePending ?? wait.moveLabel) { model.moveToAnotherProvider(task: wait.task) }
                .disabled(movePending != nil || !wait.canMove)
                .accessibilityIdentifier("providers:move:\(wait.task)")
        }
    }

    var body: some View {
        Group {
            if compact {
                VStack(alignment: .leading, spacing: theme.spacingSmall) { title; move }
            } else {
                HStack { title; Spacer(); move }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .contain)
    }
}

/// The cards: fixed-width in a row, highest priority first, wrapping when the window is narrow;
/// a vertical list on the phone. Task 2259: a card is dragged by its handle only. While it is, the
/// real card follows the pointer, a dotted placeholder holds the slot it will land in, the other
/// cards move to open that slot, and a strip above every slot marks the landing place in green.
struct ProviderCardsLayout: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let cards: [ProviderCard]
    var compact = false
    /// A drag drawn without a pointer, for offscreen renders: the dragged card's index and the landing slot.
    var preview: (from: Int, to: Int)? = nil
    @State private var drag: ProviderCardDrag?
    @State private var offset: CGSize = .zero
    /// Each slot's frame (strip and card) in `space`, by slot index.
    @State private var frames: [Int: CGRect] = [:]
    /// The slot frames the pointer is tested against: those of the layout with the strips shown and
    /// the order not yet changed, so cards of other heights moving cannot make the slot swing back.
    @State private var hitFrames: [CGRect]?
    /// The order just sent, shown until the cards next change.
    @State private var pending: [String]?
    /// Esc pressed during this drag: its release changes nothing.
    @State private var cancelled = false
    @GestureState private var pressing = false
    #if canImport(AppKit)
    @State private var escape: Any?
    #endif

    static let space = "providers.cards"
    static let column: CGFloat = 320

    private var names: [String] { cards.map(\.name) }

    /// The order before any drag: the one just sent while the daemon has not reported it yet.
    private var base: [String] {
        if let p = pending, p.sorted() == names.sorted() { return p }
        return names
    }

    /// The drag in progress as indexes: where the card was and the slot it would land in.
    private var current: (from: Int, to: Int)? {
        if let p = preview { return p }
        guard let d = drag, base.indices.contains(d.from), base[d.from] == d.name else { return nil }
        return (d.from, d.to)
    }

    private func slots(_ f: [Int: CGRect]) -> [CGRect]? {
        let s = (0..<cards.count).compactMap { f[$0] }
        return s.count == cards.count ? s : nil
    }

    private func status(_ name: String) -> Mason_V1_ProviderStatus? {
        (model.usage?.providers ?? []).first { $0.name == name }
    }

    var body: some View {
        let order = base
        let now = current
        let shown = now.map { ProviderCards.move(order, from: $0.from, to: $0.to) } ?? order
        ProviderCardsFlow(column: compact ? nil : Self.column, spacing: theme.spacingLarge) {
            ForEach(cards) { c in
                let slot = shown.firstIndex(of: c.name) ?? 0
                cell(c, slot: slot, from: order.firstIndex(of: c.name) ?? 0, now: now, order: order)
                    .layoutValue(key: ProviderSlot.self, value: slot)
            }
        }
        .coordinateSpace(name: Self.space)
        .onPreferenceChange(ProviderSlotFrames.self) { f in
            frames = f
            if let d = drag, d.to == d.from, let s = slots(f) { hitFrames = s }
        }
        .overlay(alignment: .topLeading) { lifted(order) }
        .onChange(of: pressing) { _, down in
            if down {
                cancelled = false
            } else if drag != nil {
                // A gesture the system cancelled never calls onEnded; one that ended has by now.
                DispatchQueue.main.async { finish() }
            }
        }
        .onChange(of: cards) { _, _ in pending = nil }
        #if canImport(AppKit)
        .onChange(of: drag == nil) { _, ended in if ended { stopEscape() } else { startEscape() } }
        .onDisappear { stopEscape() }
        #else
        .onKeyPress(.escape) {
            guard drag != nil else { return .ignored }
            cancelled = true
            finish()
            return .handled
        }
        #endif
    }

    @ViewBuilder
    private func cell(_ c: ProviderCard, slot: Int, from: Int, now: (from: Int, to: Int)?, order: [String]) -> some View {
        let dragged = now.map { order.indices.contains($0.from) && order[$0.from] == c.name } ?? false
        VStack(alignment: .leading, spacing: theme.spacingSmall) {
            if let now {
                let s = ProviderCards.stripState(index: slot, from: now.from, to: now.to)
                ProviderDropStrip(highlighted: s.highlighted, text: s.text)
                    .accessibilityIdentifier("providers:strip:\(slot)")
            }
            ProviderCardView(
                model: model, card: c, rank: ProviderCards.rankLabel(slot, routing: model.providerRouting),
                status: status(c.name), names: order,
                handle: model.canAct
                    ? AnyView(ProviderDragHandle(name: c.name).highPriorityGesture(gesture(c.name, from: from))) : nil)
                // The dragged card stays here, unseen, so its handle keeps the gesture; the
                // copy that follows the pointer is `lifted`.
                .opacity(dragged ? 0 : 1)
                .overlay { if dragged { ProviderPlaceholder() } }
        }
        .background(GeometryReader { g in
            Color.clear.preference(key: ProviderSlotFrames.self, value: [slot: g.frame(in: .named(Self.space))])
        })
    }

    /// The dragged card, where the pointer has taken it.
    @ViewBuilder
    private func lifted(_ order: [String]) -> some View {
        if preview == nil, let d = drag, current != nil, let c = cards.first(where: { $0.name == d.name }) {
            ProviderCardView(
                model: model, card: c, rank: ProviderCards.rankLabel(d.to, routing: model.providerRouting),
                status: status(c.name), names: order, handle: AnyView(ProviderDragHandle(name: nil)))
                .frame(width: d.start.width)
                .shadow(color: .black.opacity(0.25), radius: 8, y: 3)
                .offset(x: d.start.minX + offset.width, y: d.start.minY + offset.height)
                .allowsHitTesting(false)
                .transaction { $0.animation = nil }
        }
    }

    private func gesture(_ name: String, from: Int) -> some Gesture {
        DragGesture(minimumDistance: 1, coordinateSpace: .named(Self.space))
            .updating($pressing) { _, state, _ in state = true }
            .onChanged { v in moved(name, from: from, value: v) }
            .onEnded { _ in ended(name, from: from) }
    }

    private func moved(_ name: String, from: Int, value v: DragGesture.Value) {
        guard !cancelled, model.canAct, base.indices.contains(from), base[from] == name else { return }
        offset = v.translation
        guard drag?.name == name else {
            hitFrames = nil
            withAnimation(.easeOut(duration: 0.15)) {
                drag = ProviderCardDrag(name: name, from: from, to: from, start: frames[from] ?? .zero)
            }
            return
        }
        let to = ProviderCards.dropIndex(frames: hitFrames ?? slots(frames) ?? [], point: v.location, from: from)
        if to != drag?.to { withAnimation(.easeInOut(duration: 0.2)) { drag?.to = to } }
    }

    private func ended(_ name: String, from: Int) {
        let to = drag?.name == name ? drag?.to : nil
        let wasCancelled = cancelled
        cancelled = false
        finish()
        guard !wasCancelled, let to, model.canAct, !model.isPending(kind: "providers", name: "order") else { return }
        let order = base
        let next = ProviderCards.move(order, from: from, to: to)
        if next != order {
            pending = next
            model.orderProviders(next)
        }
    }

    /// End the drag, dropped or not: the strips and the lifted card go away.
    private func finish() {
        drag = nil
        hitFrames = nil
        offset = .zero
    }

    #if canImport(AppKit)
    /// Esc during a drag puts the card back; the release that follows changes nothing.
    private func startEscape() {
        guard escape == nil else { return }
        escape = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { e in
            guard e.keyCode == 53 else { return e }
            MainActor.assumeIsolated {
                cancelled = true
                finish()
            }
            return nil
        }
    }

    private func stopEscape() {
        if let m = escape { NSEvent.removeMonitor(m) }
        escape = nil
    }
    #endif
}

/// A drag in progress: the card, its index before the drag, the slot it would land in, and its
/// frame when the drag began (the lifted copy is drawn there, moved by the pointer's travel).
struct ProviderCardDrag: Equatable {
    var name: String
    var from: Int
    var to: Int
    var start: CGRect
}

private struct ProviderSlotFrames: PreferenceKey {
    static let defaultValue: [Int: CGRect] = [:]
    static func reduce(value: inout [Int: CGRect], nextValue: () -> [Int: CGRect]) { value.merge(nextValue()) { $1 } }
}

/// The slot a card is drawn in (the cards stay in one order in the view tree, so a dragged card's
/// gesture survives the reflow; the layout places them by slot).
private struct ProviderSlot: LayoutValueKey {
    static let defaultValue = 0
}

/// The cards placed by slot: rows of `column`-wide cards, as many as fit, each row as tall as its
/// tallest card; or one full-width column when `column` is nil (the phone).
struct ProviderCardsFlow: Layout {
    var column: CGFloat?
    var spacing: CGFloat

    private func arrange(_ subviews: Subviews, width: CGFloat?) -> (frames: [Int: CGRect], size: CGSize) {
        let order = subviews.indices.sorted { (subviews[$0][ProviderSlot.self], $0) < (subviews[$1][ProviderSlot.self], $1) }
        let finite = width.flatMap { $0.isFinite ? $0 : nil }
        let cardWidth = column ?? finite
        var perRow = 1
        if let c = column {
            perRow = finite.map { max(1, Int(($0 + spacing) / (c + spacing))) } ?? max(1, order.count)
        }
        var frames: [Int: CGRect] = [:]
        var y: CGFloat = 0, widest: CGFloat = 0, start = 0
        while start < order.count {
            var x: CGFloat = 0, tallest: CGFloat = 0
            for i in order[start..<min(start + perRow, order.count)] {
                let s = subviews[i].sizeThatFits(ProposedViewSize(width: cardWidth, height: nil))
                let w = cardWidth ?? s.width
                frames[i] = CGRect(x: x, y: y, width: w, height: s.height)
                x += w + spacing
                tallest = max(tallest, s.height)
            }
            widest = max(widest, x - spacing)
            y += tallest + spacing
            start += perRow
        }
        return (frames, CGSize(width: widest, height: max(0, y - spacing)))
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let r = arrange(subviews, width: proposal.width)
        let w = proposal.width.flatMap { $0.isFinite ? $0 : nil } ?? r.size.width
        return CGSize(width: w, height: r.size.height)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        let r = arrange(subviews, width: bounds.width)
        for (i, v) in subviews.enumerated() {
            guard let f = r.frames[i] else { continue }
            v.place(at: CGPoint(x: bounds.minX + f.minX, y: bounds.minY + f.minY),
                    proposal: ProposedViewSize(width: f.width, height: f.height))
        }
    }
}

/// The strip above a slot while a card is dragged: green above the landing place, with what the
/// drop would do in white once the card has moved; plain elsewhere.
struct ProviderDropStrip: View {
    @Environment(\.theme) var theme
    let highlighted: Bool
    let text: String?
    static let height: CGFloat = 22

    var body: some View {
        ZStack {
            RoundedRectangle(cornerRadius: 4).fill(highlighted ? theme.ok : theme.border.opacity(0.35))
            if let text {
                Text(text).font(theme.small(.semibold)).foregroundStyle(Color.white)
                    .multilineTextAlignment(.center).fixedSize(horizontal: false, vertical: true)
                    .padding(.horizontal, 6).padding(.vertical, 2)
            }
        }
        .frame(maxWidth: .infinity, minHeight: Self.height)
    }
}

/// The empty slot the dragged card will land in: its size, a dotted border.
struct ProviderPlaceholder: View {
    @Environment(\.theme) var theme

    var body: some View {
        RoundedRectangle(cornerRadius: 6)
            .strokeBorder(theme.muted, style: StrokeStyle(lineWidth: 2, dash: [6, 4]))
            .accessibilityIdentifier("providers:placeholder")
    }
}

/// The ≡ in a card's top-left corner: the only place a drag starts. `name` nil for the lifted copy.
struct ProviderDragHandle: View {
    @Environment(\.theme) var theme
    let name: String?
    #if canImport(AppKit)
    @State private var inside = false
    #endif

    var body: some View {
        let icon = Image(systemName: "line.3.horizontal")
            .font(theme.body(.semibold)).foregroundStyle(theme.muted)
            .frame(width: 30, height: 26).contentShape(Rectangle())
            .accessibilityLabel("Drag to change priority")
            #if canImport(AppKit)
            .onHover { over in
                if over && !inside { NSCursor.openHand.push() }
                if !over && inside { NSCursor.pop() }
                inside = over
            }
            .onDisappear { if inside { NSCursor.pop(); inside = false } }
            #endif
        if let name { icon.accessibilityIdentifier("providers:handle:\(name)") } else { icon }
    }
}

extension ProviderLevel {
    func color(_ theme: Theme) -> Color {
        switch tone {
        case .ok: return theme.ok
        case .caution: return theme.accent
        case .error: return theme.attention
        case .neutral: return theme.muted
        }
    }
}

/// The frames of the page's parts, by id, in the global space (read by the fit tests).
struct ProvidersProbe: PreferenceKey {
    static let defaultValue: [String: CGRect] = [:]
    static func reduce(value: inout [String: CGRect], nextValue: () -> [String: CGRect]) { value.merge(nextValue()) { $1 } }
}

extension View {
    func providersProbe(_ id: String) -> some View {
        background(GeometryReader { g in Color.clear.preference(key: ProvidersProbe.self, value: [id: g.frame(in: .global)]) })
    }
}

extension View {
    /// Wrap onto more lines instead of ending in "…" (task 2259).
    func wraps() -> some View { fixedSize(horizontal: false, vertical: true).multilineTextAlignment(.leading) }
}

/// A task link on a provider card that wraps instead of truncating (task 2259).
struct ProviderTaskLink: View {
    let title: String
    var font: Font? = nil
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Text(title).linkStyle().wraps().frame(maxWidth: .infinity, alignment: .leading)
        }
        .buttonStyle(.plain)
        .font(font)
    }
}

/// Pause or Resume, with a refusal under it.
struct ProviderPauseButton: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let card: ProviderCard
    var alignment: HorizontalAlignment = .trailing
    var help: String?

    var body: some View {
        let pendingLabel = model.pendingLabel(kind: "provider", name: card.name)
        VStack(alignment: alignment, spacing: 2) {
            let button = Button(pendingLabel ?? (card.paused ? "Resume" : "Pause")) {
                if card.paused { model.resumeProvider(card.name) } else { model.pauseProvider(card.name) }
            }.fixedSize().disabled(pendingLabel != nil).accessibilityIdentifier("providers:pause:\(card.name)")
            if let help { button.hint(help) } else { button }
            if let why = model.namedError(kind: "provider", name: card.name) {
                Text(why).font(theme.small()).foregroundStyle(theme.attention).wraps()
                    .accessibilityIdentifier("providers:pause-error:\(card.name)")
            }
        }
    }
}

/// One account's card: a colour band and symbol from its level, its rank, its usage, its tasks.
struct ProviderCardView: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let card: ProviderCard
    var rank = ""
    var status: Mason_V1_ProviderStatus?
    var names: [String] = []
    /// The drag handle (task 2259), top-left; nil when the owner cannot reorder.
    var handle: AnyView?

    private var label: some View {
        Text(card.label).font(theme.body(.semibold))
    }

    private var extra: some View {
        Text("costing extra").font(theme.small()).foregroundStyle(theme.attention)
            .accessibilityIdentifier("providers:extra:\(card.name)")
    }

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacingSmall) {
            if handle != nil || !rank.isEmpty {
                HStack(alignment: .center, spacing: theme.spacingSmall) {
                    if let handle { handle }
                    if !rank.isEmpty {
                        Text(rank).font(theme.small()).foregroundStyle(theme.muted).wraps()
                            .accessibilityIdentifier("providers:rank:\(card.name)")
                    }
                }
            }
            HStack(alignment: .top, spacing: theme.spacingSmall) {
                Image(systemName: card.level.symbol).foregroundStyle(card.level.color(theme))
                    .accessibilityLabel(card.levelText)
                Group {
                    if card.costsExtra {
                        // The badge sits beside the label when both fit, else under it.
                        ViewThatFits(in: .horizontal) {
                            HStack(alignment: .firstTextBaseline, spacing: theme.spacingSmall) {
                                label.fixedSize()
                                extra.fixedSize()
                            }
                            VStack(alignment: .leading, spacing: 2) {
                                label.wraps()
                                extra.wraps()
                            }
                        }
                    } else {
                        label.wraps()
                    }
                }
                .layoutPriority(1)
                Spacer(minLength: 0)
                if model.canAct { ProviderPauseInHeader(model: model, card: card) }
            }
            ProviderServerRow(model: model, card: card)
            ProviderAvailabilityLine(model: model, card: card)
            ProviderFiguresView(model: model, card: card)
            Text("\(card.adapterModel) · \(card.priceCategory)").font(theme.small()).wraps()
            Text(card.tierSpeed).font(theme.small()).foregroundStyle(theme.muted).wraps()
            if !card.measured.isEmpty {
                Text("measured: \(card.measured)").font(theme.small()).foregroundStyle(theme.muted).wraps()
            }
            HStack(spacing: theme.spacingSmall) {
                Text(card.sessions).font(theme.small()).foregroundStyle(theme.muted).wraps()
                NumberEntry(value: Int(model.usage?.providers.first { $0.name == card.name }?.sessionsLimit ?? 0), range: 0...1000,
                            id: "providers:sessions:\(card.name)", decreaseID: "providers:sessions:decrease:\(card.name)",
                            increaseID: "providers:sessions:increase:\(card.name)", enabled: model.canAct) { model.setProviderSessionLimit(card.name, UInt32($0)) }
            }
            .buttonStyle(.bordered)
            .hint("Lowering the limit never stops anything running; it holds back new work until the count falls.")
            // Task 2180: the tasks on this account now.
            ForEach(card.serving) { s in
                ProviderTaskLink(title: s.text, font: theme.small()) { model.go(.task(s.task)) }
                    .opacity(s.waiting ? 0.55 : 1)
                    .accessibilityIdentifier("providers:serving:\(card.name):\(s.task)")
            }
        }
        .padding(theme.spacing)
        .frame(maxWidth: .infinity, alignment: .topLeading)
        .background(theme.surface)
        .overlay(alignment: .top) { Rectangle().fill(card.level.color(theme)).frame(height: 4) }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("provider-card:\(card.name)")
        .providersProbe("card:\(card.name)")
    }
}

/// The usage lines of a card, always shown.
struct ProviderUsageView: View {
    @Environment(\.theme) var theme
    let name: String
    let usage: ProviderUsage

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            ForEach(usage.windows) { w in
                VStack(alignment: .leading, spacing: 2) {
                    Text("\(w.label): \(w.text)").font(theme.small())
                        .foregroundStyle(w.lastKnown ? theme.muted : theme.text).wraps()
                    if let p = w.percent {
                        ProgressView(value: p / 100).tint(w.blocked ? theme.attention : nil)
                    }
                    if !w.reset.isEmpty { Text(w.reset).font(theme.small()).foregroundStyle(theme.muted).wraps() }
                    if w.lastKnown && !w.age.isEmpty { Text(w.age).font(theme.small()).foregroundStyle(theme.muted).wraps() }
                    if !w.runsOut.isEmpty { Text(w.runsOut).font(theme.small()).foregroundStyle(providerToneColor(theme, w.tone)).wraps() }
                }
                .accessibilityElement(children: .combine)
                .accessibilityIdentifier("usage-window:\(name):\(w.id)")
            }
            if !usage.credit.isEmpty { Text(usage.credit).font(theme.small()).wraps() }
            if !usage.budget.isEmpty { Text(usage.budget).font(theme.small()).wraps() }
            if !usage.tokensWindow.isEmpty { Text(usage.tokensWindow).font(theme.small()).wraps() }
            if !usage.tokensWeek.isEmpty { Text(usage.tokensWeek).font(theme.small()).wraps() }
            Text(usage.age).font(theme.small()).foregroundStyle(theme.muted).wraps()
        }
    }
}

/// The + dialog.
struct AddProviderSheet: View {
    @Environment(\.theme) var theme
    @Bindable var model: MonitorModel

    var body: some View {
        if let f = model.addProvider { AddProviderContent(model: model, form: f) }
    }
}

struct AddProviderContent: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let form: AddProviderForm

    private func bind(_ kp: WritableKeyPath<AddProviderForm, String>) -> Binding<String> {
        Binding(get: { form[keyPath: kp] }, set: { model.addProvider?[keyPath: kp] = $0 })
    }

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacing) {
            Text("Add provider").font(theme.title())
            Picker("Adapter", selection: Binding(get: { form.adapter }, set: { model.addProvider?.choose(adapter: $0) })) {
                Text("Choose…").tag("")
                ForEach(form.adapters, id: \.name) { Text($0.name).tag($0.name) }
            }.accessibilityIdentifier("add-provider:adapter")
            if let a = form.chosen {
                Text("Install: \(a.install)").font(theme.small()).textSelection(.enabled)
                Text("Log in: \(a.login)").font(theme.small()).textSelection(.enabled)
                if !a.loginNote.isEmpty { Text(a.loginNote).font(theme.small()).foregroundStyle(theme.muted) }
                TextField("Name", text: bind(\.name))
                Picker("Billing", selection: bind(\.billing)) {
                    ForEach(form.billingChoices, id: \.self) { Text($0).tag($0) }
                }
                TextField("Model (optional)", text: bind(\.model))
                TextField("Env file with keys (optional)", text: bind(\.envFile))
                if form.billing == "api" { TextField("Monthly budget, USD", text: bind(\.monthlyBudget)) }
                if form.billing == "credits" { TextField("Monthly credit, USD", text: bind(\.monthlyCredit)) }
            }
            if let r = form.refusal { Text(r).foregroundStyle(theme.attention).accessibilityIdentifier("add-provider:refusal") }
            if let t = form.test {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Test: \(t.state)").font(theme.body(.semibold)).accessibilityIdentifier("add-provider:test-state")
                    ForEach(Array(t.lines.suffix(12).enumerated()), id: \.offset) { _, l in Text(l).font(theme.small()) }
                }
                if t.running {
                    TimelineView(.periodic(from: .now, by: 2)) { _ in Color.clear.frame(height: 0).onAppear { model.pollProviderTest() } }
                }
            }
            HStack {
                Button("Cancel") { model.closeAddProvider() }
                Spacer()
                let addPending = model.isPending(kind: "providers", name: "add")
                Button(addPending ? "Adding…" : "Test") { model.submitAddProvider(thenTest: true) }.disabled(!form.canSubmit || addPending)
                    .accessibilityIdentifier("add-provider:test")
                Button("Save") { if form.added { model.closeAddProvider() } else { model.submitAddProvider(thenTest: false) } }
                    .disabled((!form.canSubmit && !form.added) || addPending).accessibilityIdentifier("add-provider:save")
            }
            Text("Test adds the account first, then runs a short smoke test on it.").font(theme.small()).foregroundStyle(theme.muted)
        }
        .padding(theme.spacingLarge)
        .frame(minWidth: 420)
    }
}
