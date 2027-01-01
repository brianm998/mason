// SPDX-License-Identifier: GPL-3.0-or-later

#if os(macOS)
import AppKit
import MonitorCore
import SwiftUI
import UniformTypeIdentifiers

/// The Mac monitor's views for files attached to a task. iPhone and iPad have none.

extension PasteContent {
    /// What `board` holds: copied files, text, or an image (PNG, else a TIFF made into one).
    init(board: NSPasteboard) {
        let urls = board.readObjects(forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: true]) as? [URL] ?? []
        var image = board.data(forType: .png)
        if image == nil, let tiff = board.data(forType: .tiff) {
            image = NSBitmapImageRep(data: tiff)?.representation(using: .png, properties: [:])
        }
        self.init(text: board.string(forType: .string), files: urls, image: image)
    }
}

/// The files a drag carries: the dragged files, else the dragged images.
@MainActor
func droppedAttachments(_ providers: [NSItemProvider], take: @escaping @MainActor ([AttachmentSource]) -> Void) {
    for p in providers {
        if p.hasItemConformingToTypeIdentifier(UTType.fileURL.identifier) {
            _ = p.loadObject(ofClass: URL.self) { url, _ in
                guard let url else { return }
                Task { @MainActor in take([.file(url)]) }
            }
        } else if let type = p.registeredTypeIdentifiers.compactMap({ UTType($0) }).first(where: { $0.conforms(to: .image) }) {
            let name = "dropped image.\(type.preferredFilenameExtension ?? "png")"
            _ = p.loadDataRepresentation(forTypeIdentifier: type.identifier) { data, _ in
                guard let data else { return }
                Task { @MainActor in take([.data(name: name, data)]) }
            }
        }
    }
}

/// Command-V in this view's window, while `active`: a text field would swallow an image paste, so
/// the key is read before it. A paste with text is passed on untouched.
private struct PasteCatcher: NSViewRepresentable {
    let active: Bool
    let take: @MainActor ([AttachmentSource]) -> Void

    final class Holder: NSView {
        var active = false
        var take: (@MainActor ([AttachmentSource]) -> Void)?
        private var monitor: Any?

        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            if let m = monitor { NSEvent.removeMonitor(m); monitor = nil }
            guard window != nil else { return }
            monitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self] e in
                guard let self, self.active, e.window === self.window,
                      e.modifierFlags.intersection(.deviceIndependentFlagsMask).subtracting(.capsLock) == .command,
                      e.charactersIgnoringModifiers?.lowercased() == "v" else { return e }
                let found = PasteContent(board: .general).attachments
                guard !found.isEmpty else { return e }
                MainActor.assumeIsolated { self.take?(found) }
                return nil
            }
        }

        override func hitTest(_ point: NSPoint) -> NSView? { nil }
    }

    func makeNSView(context: Context) -> Holder { Holder() }

    func updateNSView(_ v: Holder, context: Context) {
        v.active = active
        v.take = take
    }
}

private struct AttachmentInput: ViewModifier {
    @Environment(\.theme) var theme
    let enabled: Bool
    let pasting: Bool
    let take: @MainActor ([AttachmentSource]) -> Void
    @State private var targeted = false

    func body(content: Content) -> some View {
        content
            .background(PasteCatcher(active: enabled && pasting, take: take))
            .onDrop(of: enabled ? [.fileURL, .image] : [], isTargeted: $targeted) { providers in
                droppedAttachments(providers, take: take)
                return true
            }
            .overlay {
                if targeted && enabled {
                    RoundedRectangle(cornerRadius: theme.radius).stroke(theme.text, lineWidth: 2)
                        .allowsHitTesting(false)
                }
            }
    }
}

extension View {
    /// Files dropped on the view, and pasted while `pasting`, go to `take`.
    func attachmentInput(enabled: Bool, pasting: Bool, take: @escaping @MainActor ([AttachmentSource]) -> Void) -> some View {
        modifier(AttachmentInput(enabled: enabled, pasting: pasting, take: take))
    }
}

struct AttachFileButton: View {
    let identifier: String
    let take: @MainActor ([AttachmentSource]) -> Void

    var body: some View {
        Button("Attach file…") {
            let panel = NSOpenPanel()
            panel.canChooseFiles = true
            panel.canChooseDirectories = false
            panel.allowsMultipleSelection = true
            if panel.runModal() == .OK { take(panel.urls.map { .file($0) }) }
        }
        .fixedSize()
        .accessibilityIdentifier(identifier)
    }
}

/// One attached file: a thumbnail for an image, the name and size, open and remove.
struct AttachmentRow: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let task: UInt64
    let file: AttachmentInfo
    let canRemove: Bool

    var body: some View {
        HStack(spacing: theme.spacing) {
            if file.isImage {
                Group {
                    if let d = model.attachments.contents[AttachmentStore.contentKey(task: task, file)], let i = NSImage(data: d) {
                        Image(nsImage: i).resizable().scaledToFit()
                    } else {
                        Image(systemName: "photo").foregroundStyle(theme.muted)
                    }
                }
                .frame(width: theme.cell * 2, height: theme.cell * 2)
                .task(id: AttachmentStore.contentKey(task: task, file)) {
                    _ = await model.attachments.content(task: task, file)
                }
            }
            Text(file.name).font(theme.body()).lineLimit(1).truncationMode(.middle)
            Text(ByteCountFormatter.string(fromByteCount: Int64(file.bytes), countStyle: .file))
                .font(theme.small()).foregroundStyle(theme.muted).fixedSize()
            Button("Open") { Task { await open() } }
                .accessibilityIdentifier("attachment:\(task):open:\(file.name)")
            if canRemove {
                Button("Remove") { Task { await model.attachments.remove(task: task, name: file.name) } }
                    .accessibilityIdentifier("attachment:\(task):remove:\(file.name)")
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("attachment:\(task):\(file.name)")
    }

    /// A copy in the temporary folder, opened by the Mac.
    private func open() async {
        guard let data = await model.attachments.content(task: task, file) else { return }
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("mason-attachments/\(task)/\(UUID().uuidString)")
        let url = dir.appendingPathComponent((file.name as NSString).lastPathComponent)
        do {
            try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
            try data.write(to: url)
            NSWorkspace.shared.open(url)
        } catch {
            model.lastResult = "Could not open \(file.name): \(error.localizedDescription)"
        }
    }
}

/// The names being sent, and what the daemon said about one it refused.
struct AttachmentStatus: View {
    @Environment(\.theme) var theme
    let store: AttachmentStore
    let task: UInt64

    var body: some View {
        ForEach(Array((store.uploading[task] ?? []).enumerated()), id: \.offset) { _, n in
            Text("Uploading \(n)…").font(theme.small()).foregroundStyle(theme.muted)
        }
        if store.isWaiting(task) {
            Text("The answer is sent when the upload ends.").font(theme.small()).foregroundStyle(theme.muted)
                .accessibilityIdentifier("attachments:\(task):waiting")
        }
        if let e = store.errors[task] {
            Text(e).font(theme.body()).foregroundStyle(theme.attention)
                .fixedSize(horizontal: false, vertical: true)
                .accessibilityIdentifier("attachments:\(task):error")
        }
    }
}

/// The files attached from a question card.
struct CardAttachments: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let task: UInt64

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacingSmall) {
            ForEach(model.attachments.cardFiles(task: task)) { f in
                AttachmentRow(model: model, task: task, file: f, canRemove: model.canAct)
            }
            AttachmentStatus(store: model.attachments, task: task)
        }
    }
}

/// The task page's "Attachments": shown while the task is open, or when it has files.
struct TaskAttachmentsSection: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let task: UInt64
    let state: String

    static func isOpen(_ state: String) -> Bool { !["landed", "canceled"].contains(state) }

    static func shows(state: String, files: Int) -> Bool { isOpen(state) || files > 0 }

    var body: some View {
        let files = model.attachments.files[task] ?? []
        let canChange = Self.isOpen(state) && model.canAct
        Group {
            if Self.shows(state: state, files: files.count) {
                VStack(alignment: .leading, spacing: theme.spacingSmall) {
                    Text("Attachments").font(theme.body(.semibold))
                    ForEach(files) { f in
                        AttachmentRow(model: model, task: task, file: f, canRemove: canChange)
                    }
                    AttachmentStatus(store: model.attachments, task: task)
                    if canChange {
                        AttachFileButton(identifier: "attachments:\(task):attach") { model.attachments.attach(task: task, $0) }
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
                .attachmentInput(enabled: canChange, pasting: false) { model.attachments.attach(task: task, $0) }
                .accessibilityElement(children: .contain)
                .accessibilityIdentifier("attachments:\(task)")
            } else {
                // Still asks for the list: a finished task that has files shows them.
                Color.clear.frame(height: 0)
            }
        }
        .task(id: "\(task):\(state):\(model.connected)") {
            if model.connected { await model.attachments.refresh(task: task) }
        }
    }
}

/// Add task: the files to go with the new task.
struct NewTaskAttachments: View {
    @Environment(\.theme) var theme
    let filing: NewTaskFiling

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacingSmall) {
            ForEach(Array(filing.pending.enumerated()), id: \.offset) { i, s in
                HStack(spacing: theme.spacing) {
                    Text(s.name).font(theme.body()).lineLimit(1).truncationMode(.middle)
                    Button("Remove") { filing.remove(at: i) }
                        .disabled(filing.busy)
                        .accessibilityIdentifier("add-task:remove:\(i)")
                }
            }
            if filing.busy {
                Text("Adding…").font(theme.small()).foregroundStyle(theme.muted)
            }
            if let e = filing.error {
                Text(e).font(theme.body()).foregroundStyle(theme.attention)
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityIdentifier("add-task:error")
            }
            AttachFileButton(identifier: "add-task:attach") { filing.add($0) }
                .disabled(filing.busy)
        }
    }
}
#endif
