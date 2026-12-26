// SPDX-License-Identifier: GPL-3.0-or-later

import MonitorCore
import SwiftUI
#if canImport(AppKit)
import AppKit
#endif

struct ScrollMetrics: Equatable {
    var offset: CGFloat = 0
    var height: CGFloat = 0

    func heightChange(from stored: CGFloat) -> CGFloat? {
        let points = height.rounded()
        return points == stored ? nil : points
    }
}

#if canImport(AppKit)
/// The AppKit scroll view that holds the page. SwiftUI's preferences do not follow every scroll
/// of it, so on the Mac the offset is read from its clip view and the page is put back through it.
@MainActor
final class ScrollHandle {
    weak var clip: NSClipView?
    var token: NSObjectProtocol?
    /// False while the page holds still: its offset is then not the history's.
    var reports = true
    var onOffset: (CGFloat) -> Void = { _ in }

    var offset: CGFloat { clip?.bounds.origin.y ?? 0 }
    var maxOffset: CGFloat {
        guard let c = clip, let d = c.documentView else { return 0 }
        return max(0, d.frame.height - c.bounds.height)
    }

    func attach(_ view: NSView) {
        guard let sv = view.enclosingScrollView, sv.contentView !== clip else { return }
        if let token { NotificationCenter.default.removeObserver(token) }
        clip = sv.contentView
        sv.contentView.postsBoundsChangedNotifications = true
        token = NotificationCenter.default.addObserver(
            forName: NSView.boundsDidChangeNotification, object: sv.contentView, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { if let self, self.reports { self.onOffset(self.offset) } }
        }
    }

    func scroll(to y: CGFloat) {
        guard let c = clip, let sv = c.superview as? NSScrollView else { return }
        c.scroll(to: NSPoint(x: c.bounds.origin.x, y: max(0, min(y, maxOffset))))
        sv.reflectScrolledClipView(c)
    }

    deinit { if let token { NotificationCenter.default.removeObserver(token) } }
}

private struct ScrollProbe: NSViewRepresentable {
    let handle: ScrollHandle
    func makeNSView(context: Context) -> NSView { NSView() }
    func updateNSView(_ v: NSView, context: Context) {
        let h = handle
        DispatchQueue.main.async { h.attach(v) }
    }
}
#else
/// Only the delayed restore reads this. Updating it must not invalidate the page.
private final class ScrollHandle {
    var offset: CGFloat = 0
}
#endif

private struct RestoreKey: Equatable { var ready: Bool; var tall: Bool; var scrolls: Bool }

private struct ScrollMetricsKey: PreferenceKey {
    static let defaultValue = ScrollMetrics()
    static func reduce(value: inout ScrollMetrics, nextValue: () -> ScrollMetrics) { value = nextValue() }
}

/// A vertically scrolling page whose position survives back and forward. It reports its offset to
/// the model, and on arrival by back or forward puts the page where the history saved it: once,
/// when `ready` (the content has arrived), only if the owner has not scrolled meanwhile, clamped
/// to what is there. Later updates never move it again. The main view gives it a fresh identity
/// on every visit.
///
/// With `scrolls` false the content is held at the view's height, nothing is reported or restored,
/// and the content keeps its identity when `scrolls` changes (task #3765).
struct RestoringScroll<Content: View>: View {
    let model: MonitorModel
    var ready: Bool = true
    var scrolls: Bool = true
    @ViewBuilder var content: () -> Content

    @State private var target: Double
    @State private var settled: Bool
    @State private var contentHeight: CGFloat = 0
    @State private var handle = ScrollHandle()

    private static var space: String { "mason.scroll" }
    private static var marker: String { "mason.scroll.restore" }

    init(model: MonitorModel, ready: Bool = true, scrolls: Bool = true, @ViewBuilder content: @escaping () -> Content) {
        self.model = model
        self.ready = ready
        self.scrolls = scrolls
        self.content = content
        let t = model.history.restore
        _target = State(initialValue: t)
        _settled = State(initialValue: t <= 0)
    }

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                content()
                    .containerRelativeFrame(scrolls ? [] : .vertical, alignment: .topLeading)
                    #if canImport(AppKit)
                    .background(ScrollProbe(handle: handle))
                    #endif
                    .background(GeometryReader { g in
                        #if canImport(AppKit)
                        Color.clear.preference(key: ScrollMetricsKey.self, value: ScrollMetrics(height: g.size.height))
                        #else
                        Color.clear.preference(
                            key: ScrollMetricsKey.self,
                            value: ScrollMetrics(offset: -g.frame(in: .named(Self.space)).minY, height: g.size.height))
                        #endif
                    })
                    .overlay(alignment: .topLeading) {
                        if !settled {
                            // Where the page should open: scrolling to this marker, which sits
                            // `target` down the content (under a spacer), puts the top of the view there.
                            VStack(spacing: 0) {
                                Color.clear.frame(width: 1, height: max(0, min(CGFloat(target), contentHeight - 1)))
                                Color.clear.frame(width: 1, height: 1).id(Self.marker)
                            }
                        }
                    }
            }
            .coordinateSpace(name: Self.space)
            #if canImport(AppKit)
            .onChange(of: scrolls) { _, on in
                handle.reports = on
                if !on { handle.scroll(to: 0) }
            }
            .onAppear {
                handle.reports = scrolls
                handle.onOffset = { y in
                    if settled || y >= 1 { model.reportScroll(Double(y)) }
                }
            }
            #endif
            .onPreferenceChange(ScrollMetricsKey.self) { m in
                if let height = m.heightChange(from: contentHeight) { contentHeight = height }
                #if !canImport(AppKit)
                handle.offset = m.offset
                if scrolls, settled || m.offset >= 1 { model.reportScroll(Double(m.offset)) }
                #endif
            }
            .task(id: RestoreKey(ready: ready, tall: contentHeight > CGFloat(target), scrolls: scrolls)) {
                guard ready, scrolls, !settled else { return }
                // Let the content lay out, then put the page back unless the owner has scrolled.
                try? await Task.sleep(nanoseconds: 60_000_000)
                if Task.isCancelled { return }
                #if canImport(AppKit)
                var waits = 0
                while handle.clip == nil, waits < 40 {
                    try? await Task.sleep(nanoseconds: 50_000_000)
                    waits += 1
                }
                if Task.isCancelled { return }
                if handle.offset < 1 { handle.scroll(to: CGFloat(target)) }
                let reached = handle.maxOffset >= CGFloat(target) - 1 || handle.offset >= 1
                #else
                if handle.offset < 1 { proxy.scrollTo(Self.marker, anchor: .top) }
                let reached = contentHeight > CGFloat(target) || handle.offset >= 1
                #endif
                // Content still shorter than the target: data may yet arrive, so stay unsettled
                // and restore again when it has grown.
                if reached { settled = true }
            }
        }
    }
}
