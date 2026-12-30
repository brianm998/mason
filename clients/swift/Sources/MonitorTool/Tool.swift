// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import Foundation
import MasonProtocol
import MasonMascot
import MonitorCore
import MonitorUI
import SwiftUI

/// `monitor-tool`: what the exit test and the owner checkpoint use.
///
///     monitor-tool conformance --port P --out DIR   dump what the client shows at every demo checkpoint
///     monitor-tool snapshot --port P --out DIR      render screenshots from `masond --demo-manual`
///     monitor-tool snapshot --ipad --port P --out DIR   the same at iPad landscape sizes (1366x1024, 1180x820), light and dark, via ImageRenderer
///     monitor-tool snapshot --phone [--landscape] --port P --out DIR   home, a task, a section and Landing at the phone sizes (portrait 393x852, 375x667; landscape 852x393, 932x430), light and dark, via ImageRenderer
///     monitor-tool snapshot --appstore --port P --out DIR   App Store sets: iPhone 6.9" (1320x2868) and iPad 13" (2064x2752), portrait and landscape, via ImageRenderer
///     monitor-tool editor --port P --project NAME [--step S] --out DIR   dump what the pipeline editor shows
///     monitor-tool answer --port P --task N [--option 1 | --text WORDS] [--context TEXT] [--hash H]   answer a task's open question as the monitor does
///     monitor-tool approve --port P --task N [--diff HASH]   what the Approve button sends (the hold's diff hash, as shown)
///     monitor-tool reject --port P --task N [--reason WORDS]   what the Reject button sends
///     monitor-tool task-page --port P --task N --out DIR   screenshot of a task's page (a real daemon), and whether any JSON shows
///     monitor-tool dump --port P --out DIR          write what the home page shows now (a real daemon), as items
///     monitor-tool mascot-check                     load every mascot image; exit 1 if one is missing
///     monitor-tool usage --port P --out DIR         write what the LLM usage page shows (the demo daemon), as items
///     monitor-tool remote --host H --port P --fp HEX --token T   connect through PinnedSocket and RemoteDiscovery, print the snapshot
///     monitor-tool instructions --port P --task N --option K --say TEXT [--switch-account A --expect-partial --say-again T --say-after T]   open the Instructions dialog on option K, tick, write to the steps chat, follow the revision, send the answer
///     monitor-tool cancel --port P --task N         cancel a task as the Cancel button does
///     monitor-tool skip --port P --task N [--step S]  skip a test step as the Skip button does
@main
struct Tool {
    /// Connects as the iOS app does to a paired daemon (no Bonjour source: the address is the
    /// pairing's), waits for a snapshot and exits 0, or exits 1 when none arrives.
    @MainActor
    static func remote(_ args: [String]) async -> Never {
        func opt(_ n: String) -> String? { args.firstIndex(of: n).flatMap { $0 + 1 < args.count ? args[$0 + 1] : nil } }
        guard let host = opt("--host"), let port = opt("--port").flatMap({ UInt16($0) }),
              let fp = opt("--fp"), let token = opt("--token") else { fail("--host H --port P --fp HEX --token T") }
        let tokens = MemoryTokenStore()
        tokens.setToken(token, forFingerprint: fp)
        let model = MonitorModel()
        let session = RemoteSession(
            model: model, store: MemoryPairedStore(PairedRecord(host: host, port: port, fingerprint: fp, role: "owner")),
            tokens: tokens, source: nil)
        session.activate()
        await until("a snapshot over the pinned socket") { model.connected && model.header != nil }
        print("remote snapshot received via \(model.linkStatus ?? "?")")
        exit(0)
    }

    @MainActor
    static func main() async {
        _ = NSApplication.shared
        var args = Array(CommandLine.arguments.dropFirst())
        if args.first == "mascot-check" { exit(Mascot.selfCheck() ? 0 : 1) }
        guard !args.isEmpty else { fail("usage: monitor-tool conformance|snapshot --port P --out DIR") }
        let cmd = args.removeFirst()
        if cmd == "remote" { await remote(args) }
        guard let port = Discovery.port(arguments: args) else { fail("--port P (or --data-dir D)") }
        var out = URL(fileURLWithPath: "/tmp")
        if !["answer", "cancel", "skip", "approve", "reject", "chat", "instructions"].contains(cmd) {
            guard let o = args.firstIndex(of: "--out"), o + 1 < args.count else { fail("--out DIR") }
            out = URL(fileURLWithPath: args[o + 1])
            try? FileManager.default.createDirectory(at: out, withIntermediateDirectories: true)
        }

        let model = MonitorModel()
        let connection = MonitorConnection(model: model, discover: { Discovery.info(arguments: args) ?? DaemonInfo(port: port) })
        connection.start()
        await until("a connection") { model.connected && model.header != nil && model.sidebar != nil && model.home != nil }

        switch cmd {
        case "conformance": await conformance(model, out)
        case "editor": await editor(model, args, out)
        case "snapshot":
            if args.contains("--appstore") { await appStoreSnapshots(model, out) }
            else if args.contains("--phone") { await phoneSnapshots(model, out, landscape: args.contains("--landscape")) }
            else if args.contains("--ipad") { await ipadSnapshots(model, out) }
            else { await snapshots(model, out) }
        case "task-page": await taskPage(model, args, out)
        case "answer": await answer(model, args)
        case "chat": await chat(model, args)
        case "instructions": await instructions(model, args)
        case "approve", "reject": await approval(model, cmd, args)
        case "dump":
            await settle(model)
            let items = model.visibleItems().map(\.json)
            let data = try! JSONSerialization.data(withJSONObject: items, options: [.prettyPrinted, .sortedKeys])
            try! data.write(to: out.appendingPathComponent("checkpoint-0.json"))
            print("the monitor shows \(items.count) items")
        case "usage":
            // The LLM usage page, as items (compared with `conformance usage-expected`).
            model.go(.usage)
            await until("the usage view") { model.usage != nil }
            await settle(model)
            let items = model.visibleItems().map(\.json)
            let data = try! JSONSerialization.data(withJSONObject: items, options: [.prettyPrinted, .sortedKeys])
            try! data.write(to: out.appendingPathComponent("checkpoint-0.json"))
            print("the usage page shows \(items.count) items")
        case "cancel", "skip": await act(model, cmd, args)
        default: fail("unknown command \(cmd)")
        }
        exit(0)
    }

    static func fail(_ m: String) -> Never {
        FileHandle.standardError.write(Data("monitor-tool: \(m)\n".utf8))
        exit(2)
    }

    /// Wait for a condition on the main actor. `held`, when given, says what the model had at the timeout.
    @MainActor
    static func until(_ what: String, seconds: Double = 15, held: (@MainActor () -> String)? = nil, _ cond: @MainActor () -> Bool) async {
        let end = Date().addingTimeInterval(seconds)
        while !cond() {
            if Date() > end { fail("timed out waiting for \(what)" + (held.map { " (\($0()))" } ?? "")) }
            try? await Task.sleep(nanoseconds: 50_000_000)
        }
    }

    /// Let the views settle: wait until the model reaches the daemon's seq (from GET /status),
    /// giving up on it after 1.5 s with no new sequence number; 60 s is a hard limit.
    @MainActor
    static func settle(_ model: MonitorModel, atLeast floor: UInt64 = 0) async {
        var target: UInt64 = 0
        var got = false
        model.onResult = { r in
            if r.id == "settle-status" {
                let v = (try? JSONSerialization.jsonObject(with: Data(r.json.utf8))) as? [String: Any]
                if let n = v?["seq"] as? NSNumber { target = n.uint64Value }
                else if let s = v?["seq"] as? String, let n = UInt64(s) { target = n }
                got = true
            }
        }
        var c = Mason_V1_Command()
        c.id = "settle-status"
        c.raw = .with { $0.method = "GET"; $0.path = "/status" }
        model.send(c)
        await until("the daemon's status") { got }
        target = max(target, floor)
        let end = Date().addingTimeInterval(60)
        var last = model.lastViewSeq
        var quiet = 0
        while quiet < (model.lastViewSeq >= target ? 6 : 30) {
            if Date() > end { fail("the screen did not reach the daemon's seq \(target) within 60 s") }
            try? await Task.sleep(nanoseconds: 50_000_000)
            if model.lastViewSeq == last { quiet += 1 } else { quiet = 0; last = model.lastViewSeq }
        }
    }

    /// Advance the demo one step. Returns false when the script is over.
    @MainActor
    static func step(_ model: MonitorModel) async -> Bool {
        var advanced: Bool?
        var seq: UInt64 = 0
        model.onResult = { r in
            if r.id == "step" {
                let v = (try? JSONSerialization.jsonObject(with: Data(r.json.utf8))) as? [String: Any]
                seq = (v?["seq"] as? NSNumber)?.uint64Value ?? 0
                advanced = v?["advanced"] as? Bool ?? false
            }
        }
        var c = Mason_V1_Command()
        c.id = "step"
        c.raw = .with { $0.method = "POST"; $0.path = "/demo/next" }
        model.send(c)
        await until("the demo to advance") { advanced != nil }
        await settle(model, atLeast: seq)
        return advanced ?? false
    }

    // MARK: cancel and skip

    /// What the Cancel and Skip buttons send: the same commands, with the owner's identity.
    @MainActor
    static func act(_ model: MonitorModel, _ cmd: String, _ args: [String]) async {
        func opt(_ n: String) -> String? {
            args.firstIndex(of: n).flatMap { $0 + 1 < args.count ? args[$0 + 1] : nil }
        }
        guard let t = opt("--task").flatMap(UInt64.init) else { fail("--task N") }
        var result: Mason_V1_CommandResult?
        model.onResult = { r in if r.id == cmd { result = r } }
        var c = Mason_V1_Command()
        c.id = cmd
        if cmd == "cancel" {
            c.cancel = .with { $0.task = t }
        } else {
            let step = opt("--step") ?? "test"
            c.skip = .with { $0.task = t; $0.step = step }
        }
        model.send(c)
        await until("the result") { result != nil }
        guard result?.ok == true else { fail("the daemon refused: \(result?.error ?? "?")") }
        print(cmd == "cancel" ? "cancelled task #\(t)" : "skipped step \(opt("--step") ?? "test") of task #\(t)")
    }

    // MARK: instructions (s1685)

    /// The Instructions dialog as the monitor drives it, against a real daemon with a scripted
    /// agent: open the option's dialog (1-based `--option`), tick the second step, write to the
    /// steps chat so the agent revises the steps, follow the revision (ticks stay for steps whose
    /// command did not change), tick the rest, and send "Send".
    @MainActor
    static func instructions(_ model: MonitorModel, _ args: [String]) async {
        func opt(_ n: String) -> String? {
            args.firstIndex(of: n).flatMap { $0 + 1 < args.count ? args[$0 + 1] : nil }
        }
        guard let t = opt("--task").flatMap(UInt64.init), let o = opt("--option").flatMap(Int.init), o >= 1 else { fail("--task N --option K --say TEXT") }
        guard let say = opt("--say") else { fail("--say TEXT") }
        func card() -> Mason_V1_DecisionCard? { model.home?.attention.first { $0.task.id == t && $0.hasCard }?.card }
        await until("task #\(t)'s decision card") { card() != nil }
        guard model.canAct else { fail("not the owner") }
        let c = card()!
        print("card: \(c.ask)")
        print("option \(o): \(c.options[o - 1].label) [\(OwnerStepsRules.marker(c.options[o - 1]) ?? "no steps")]")
        guard model.openInstructions(task: t, card: c, option: o - 1) else { fail("option \(o) is MASON's own work, so no dialog opens") }
        var s = model.instructions!
        print("dialog: version \(s.version), \(s.steps.count) steps, done enabled: \(s.canSend)")
        // The second step does not change in the revision, so its tick must survive it.
        model.mutateInstructions { $0.set(1, .done) }
        print("ticked step 2: \(model.instructions!.remaining) to go")
        // Writing opens the steps session; the agent's revise_steps makes version 1 on the card.
        model.writeToStepsChat(say)
        await until("the revised steps", seconds: 60) {
            if let c = card() { model.followInstructions(card: c) }
            return (model.instructions?.version ?? 0) > s.version
        }
        // The cross-provider flow (s1782): partial text, Stop, send again, switch the chat's account.
        if let other = opt("--switch-account") { await stepsChatAcrossProviders(model, other: other, args: args, card: card) }
        s = model.instructions!
        print("revised: version \(s.version), \(s.steps.count) steps, previous version \(s.previous?.version ?? 0)")
        print("ticks carried: \(s.progress.map(\.status.rawValue).joined(separator: ","))")
        for i in s.steps.indices where s.progress[i].status == .pending { model.mutateInstructions { $0.set(i, i == 0 ? .changed : .done) } }
        model.mutateInstructions { $0.setNote(0, "used the other label") }
        print("done enabled: \(model.instructions!.canSend)")
        var result: Mason_V1_CommandResult?
        model.onResult = { r in if r.id == "answer-steps:\(t)" { result = r } }
        model.sendInstructionsAnswer()
        await until("the answer's result") { result != nil }
        guard result?.ok == true else { fail("the daemon refused the answer (\(result?.status ?? 0)): \(result?.error ?? "?")") }
        print("answered task #\(t) with steps_run version \(s.version)")
    }

    /// What the steps chat does after the agent revised the steps (s1782): its partial text was
    /// live, the turn is still running, so Stop it and send again; then switch the chat to
    /// another account (another provider) and send, so the new agent is given the transcript.
    @MainActor
    static func stepsChatAcrossProviders(_ model: MonitorModel, other: String, args: [String], card: @MainActor () -> Mason_V1_DecisionCard?) async {
        func opt(_ n: String) -> String? {
            args.firstIndex(of: n).flatMap { $0 + 1 < args.count ? args[$0 + 1] : nil }
        }
        func agentTexts() -> [String] { model.ownerSession?.messages.filter { $0.kind == "agent" }.map(\.text) ?? [] }
        func session() -> OwnerSessionTranscript { model.ownerSession ?? OwnerSessionTranscript() }
        await until("the steps session") { model.ownerSession != nil && model.ownerSession?.id != 0 }
        print("steps chat: \(ChatHeader.line(session()))")
        if args.contains("--expect-partial") {
            await until("the live partial text") { ChatControls.showsPartial(session()) }
            print("partial: \(session().partial.trimmingCharacters(in: .whitespaces))")
        } else {
            await until("the working turn") { ChatControls.canStop(session()) }
            print("partial: none (this adapter streams no deltas; \(session().provider))")
        }
        // The revision arrives while the turn is still running.
        await until("the revision on the card", seconds: 60) {
            if let c = card() { model.followInstructions(card: c) }
            return (model.instructions?.version ?? 0) > 0
        }
        print("revised while working: version \(model.instructions!.version)")
        // 4. Stop the turn, then send again.
        await until("the turn to be stoppable") { ChatControls.canStop(session()) }
        model.stopOwnerSession()
        await until("the stop") { session().messages.contains { $0.kind == "notice" && $0.what == "stopped" } && !session().working }
        print("stopped: the session stays \(session().ended ? "ended" : "open")")
        let first = agentTexts().count
        model.sendOwnerMessage(opt("--say-again") ?? "go on")
        // What the model held at a timeout: a lost answer and a turn that never ended look the same.
        func held() -> String {
            let s = session()
            return "state \(s.state), working \(s.working), error \(model.ownerSessionError ?? "none"), rows \(s.messages.map { "\($0.id):\($0.kind)" }.joined(separator: " "))"
        }
        await until("the answer after the stop", held: held) { agentTexts().count == first + 1 && !session().working }
        print("agent: \(agentTexts().last ?? "")")
        // 3. Switch the account: another provider's agent has no memory of the conversation.
        let before = session().messages.count
        let from = session().provider
        model.changeSessionSettings(account: other)
        await until("the account switch") { session().account == other }
        print("switched account: \(from) -> \(session().provider) (\(other))")
        print("transcript kept: \(session().messages.count >= before ? "yes" : "no"), notice: \(session().messages.contains { $0.kind == "notice" && $0.what == "settings" })")
        model.sendOwnerMessage(opt("--say-after") ?? "continue")
        await until("the other provider's answer", held: held) { agentTexts().count == first + 2 && !session().working }
        print("agent: \(agentTexts().last ?? "")")
    }

    // MARK: chat (s1661)

    /// The owner chat as the monitor drives it, against a real daemon with a scripted agent: open a
    /// task's session, send a message, stop a turn, switch the model, send again.
    /// `--task N --model M` (the model to switch to, one the account offers).
    @MainActor
    static func chat(_ model: MonitorModel, _ args: [String]) async {
        func opt(_ n: String) -> String? {
            args.firstIndex(of: n).flatMap { $0 + 1 < args.count ? args[$0 + 1] : nil }
        }
        guard let t = opt("--task").flatMap(UInt64.init) else { fail("--task N") }
        guard let other = opt("--model") else { fail("--model M") }
        model.openTaskChat(t)
        await until("the session") { model.ownerSession?.id != nil && model.ownerSession?.id != 0 && model.chatChoices != nil }
        let id = model.ownerSessionDialog ?? 0
        print("opened session #\(id): \(ChatHeader.line(model.ownerSession!))")
        func agentTexts() -> [String] { model.ownerSession?.messages.filter { $0.kind == "agent" }.map(\.text) ?? [] }
        func say(_ text: String) { model.chatComposer.draft = text; model.submitChat() }

        say("hello")
        await until("the first answer") { agentTexts().count == 1 && model.ownerSession?.working == false }
        print("agent: \(agentTexts()[0])")
        let kinds = Set(model.ownerSession?.messages.map(\.kind) ?? [])
        print("kinds: \(kinds.sorted().joined(separator: ","))")

        say("a slow one")
        await until("the turn to run") { model.ownerSession?.messages.contains { $0.kind == "status" } == true && ChatControls.canStop(model.ownerSession!) }
        // A message typed now is queued, and sent after the stop.
        say("after the stop")
        print("queued: \(model.chatComposer.queued.count)")
        model.stopOwnerSession()
        await until("the stop") { model.ownerSession?.messages.contains { $0.kind == "notice" && $0.what == "stopped" } == true }
        print("stopped: the session stays \(model.ownerSession?.ended == true ? "ended" : "open")")
        await until("the queued message's answer") { agentTexts().count == 2 && model.ownerSession?.working == false }
        print("agent: \(agentTexts()[1])")

        model.changeSessionSettings(model: other)
        await until("the model change") { model.ownerSession?.model == other }
        print("switched model to \(other): \(ChatHeader.line(model.ownerSession!))")
        say("once more")
        await until("the last answer") { agentTexts().count == 3 && model.ownerSession?.working == false }
        print("agent: \(agentTexts()[2])")
    }

    // MARK: answering

    /// What clicking an option on the decision card does: find the task's card
    /// in the Home view, send its answer with the card's hash, and wait until
    /// the task is no longer waiting for the owner.
    @MainActor
    static func answer(_ model: MonitorModel, _ args: [String]) async {
        func opt(_ n: String) -> String? {
            args.firstIndex(of: n).flatMap { $0 + 1 < args.count ? args[$0 + 1] : nil }
        }
        guard let t = opt("--task").flatMap(UInt64.init) else { fail("--task N") }
        // An option number ("1,3" for several on a multi-select card), or text for the Other box (sent as free text, as the CLI does).
        let option = opt("--text") ?? opt("--option") ?? "1"
        await until("task #\(t)'s decision card") {
            model.home?.attention.contains { $0.task.id == t && $0.hasCard } ?? false
        }
        if !model.canAct { print("not the owner: the card shows no buttons") ; print("card: \(model.home!.attention.first { $0.task.id == t }!.card.ask)"); return }
        let item = model.home!.attention.first { $0.task.id == t }!
        print("card: \(item.card.ask)")
        print("options: " + item.card.options.map { "\($0.label)\($0.recommended ? " (recommended)" : "")" }.joined(separator: " | "))
        var result: Mason_V1_CommandResult?
        model.onResult = { r in if r.id == "answer" { result = r } }
        var c = Mason_V1_Command()
        c.id = "answer"
        // --hash sends a card hash the owner was not looking at, to see a stale card refused.
        c.answer = .with { $0.task = t; $0.answer = option; $0.cardHash = opt("--hash") ?? item.card.hash; $0.context = contextText(opt("--context") ?? "") ?? "" }
        model.send(c)
        await until("the answer's result") { result != nil }
        guard result?.ok == true else { fail("the daemon refused the answer (\(result?.status ?? 0)): \(result?.error ?? "?")") }
        // What the daemon recorded as the answer ("Other: ..." for free text).
        if let v = (try? JSONSerialization.jsonObject(with: Data((result?.json ?? "").utf8))) as? [String: Any], let a = v["answer"] as? String {
            print("the daemon recorded: \(a)")
        }
        await until("the task to leave needs-you") {
            !(model.home?.attention.contains { $0.task.id == t } ?? true)
        }
        print("answered task #\(t) with \(opt("--text") != nil ? "text \"\(option)\"" : "option \(option)"); it is no longer waiting for the owner")
    }

    // MARK: approving and rejecting

    /// What the Approve and Reject buttons do: find the task's approval in the Home view, print what
    /// it shows, and send Approve (with the diff hash shown, or `--diff` to try another) or Reject.
    @MainActor
    static func approval(_ model: MonitorModel, _ cmd: String, _ args: [String]) async {
        func opt(_ n: String) -> String? {
            args.firstIndex(of: n).flatMap { $0 + 1 < args.count ? args[$0 + 1] : nil }
        }
        guard let t = opt("--task").flatMap(UInt64.init) else { fail("--task N") }
        await until("task #\(t)'s approval") {
            model.home?.attention.contains { $0.task.id == t && $0.hasApproval } ?? false
        }
        let a = model.home!.attention.first { $0.task.id == t }!.approval
        print("waiting for: \(a.waitingFor)")
        for l in a.lines { print("  - \(l)") }
        if !a.diffHash.isEmpty { print("diff: \(a.diffHash)") }
        if !a.diffCommand.isEmpty { print("show it: \(a.diffCommand)") }
        if !model.canAct { print("not the owner: the view shows no buttons"); return }
        var result: Mason_V1_CommandResult?
        model.onResult = { r in if r.id == cmd { result = r } }
        var c = Mason_V1_Command()
        c.id = cmd
        if cmd == "approve" {
            if let d = opt("--diff") { c.approveHold = .with { $0.task = t; $0.diffHash = d } }
            else if a.diffHash.isEmpty { c.approve = .with { $0.task = t } }
            else { c.approveHold = .with { $0.task = t; $0.diffHash = a.diffHash } }
        } else {
            c.reject = .with { $0.task = t; $0.reason = opt("--reason") ?? "" }
        }
        model.send(c)
        await until("the result") { result != nil }
        guard result?.ok == true else { fail("the daemon refused (\(result?.status ?? 0)): \(result?.error ?? "?")") }
        await until("the task to leave needs-you") {
            !(model.home?.attention.contains { $0.task.id == t && $0.hasApproval } ?? true)
        }
        print("\(cmd == "approve" ? "approved" : "rejected") task #\(t); it no longer waits for the owner")
    }

    // MARK: the pipeline editor

    /// What the editor shows for a project's draft, as items: the pipeline page, opened
    /// on a project with a step selected, and its `visibleItems()` written out. (Needs a
    /// real daemon: the demo has no repositories.)
    @MainActor
    static func editor(_ model: MonitorModel, _ args: [String], _ out: URL) async {
        func opt(_ n: String) -> String? {
            args.firstIndex(of: n).flatMap { $0 + 1 < args.count ? args[$0 + 1] : nil }
        }
        guard let project = opt("--project") else { fail("--project NAME") }
        let step = opt("--step") ?? ""
        model.project = project
        model.selectStep(step)
        model.go(.pipeline)
        await until("the editor for \(project)", held: { editorHeld(model) }) { model.editor?.project == project && model.editor?.selected == step }
        await settle(model)
        let items = model.visibleItems().map(\.json)
        let data = try! JSONSerialization.data(withJSONObject: items, options: [.prettyPrinted, .sortedKeys])
        try! data.write(to: out.appendingPathComponent("checkpoint-0.json"))
        print("the editor shows \(items.count) items")
    }

    /// What the model holds while the editor is awaited, for the timeout message.
    @MainActor
    static func editorHeld(_ model: MonitorModel) -> String {
        let shown = model.editor.map { "editor project '\($0.project)' step '\($0.selected)'" } ?? "no editor view"
        return "connected \(model.connected), project '\(model.project)', asked step '\(model.editorStep)', page \(model.page), \(shown), last view seq \(model.lastViewSeq)"
    }

    // MARK: conformance

    @MainActor
    static func conformance(_ model: MonitorModel, _ out: URL) async {
        var k = 0
        while true {
            await settle(model)
            let items = model.visibleItems().map(\.json)
            let data = try! JSONSerialization.data(withJSONObject: items, options: [.prettyPrinted, .sortedKeys])
            try! data.write(to: out.appendingPathComponent("checkpoint-\(k).json"))
            print("checkpoint \(k): \(items.count) visible items")
            guard await step(model) else { break }
            k += 1
        }
    }

    // MARK: screenshots

    @MainActor
    static func snapshots(_ model: MonitorModel, _ out: URL) async {
        // Checkpoint 4: a question is open, tasks are in several stages.
        for _ in 0..<4 { _ = await step(model) }
        model.setExpanded("needs_attention", true)
        shot(model, out, "home", size: CGSize(width: 1440, height: 900), dark: false)
        shot(model, out, "home-dark", size: CGSize(width: 1440, height: 900), dark: true)

        // The rest of the script: failed and landed tasks exist; open every section.
        for _ in 0..<3 { _ = await step(model) }
        for s in model.sidebar?.sections ?? [] { model.setExpanded(s.state, true) }
        shot(model, out, "sidebar-expanded", size: CGSize(width: 1440, height: 1100), dark: false)

        model.go(.task(1))
        await until("task #1") { model.taskDetail?.row.id == 1 }
        await settle(model)
        shot(model, out, "task-detail", size: CGSize(width: 1440, height: 900), dark: false)

        model.go(.task(2))
        await until("task #2") { model.taskDetail?.row.id == 2 }
        await settle(model)
        shot(model, out, "decision-card", size: CGSize(width: 1440, height: 900), dark: false)

        model.zoomIn(); model.zoomIn(); model.zoomIn()
        model.goHome()
        await settle(model)
        shot(model, out, "home-larger-text", size: CGSize(width: 1440, height: 900), dark: false)
    }

    /// Home and a task's page at both iPad sizes, light and dark: four images per size.
    @MainActor
    static func ipadSnapshots(_ model: MonitorModel, _ out: URL) async {
        for _ in 0..<4 { _ = await step(model) }
        model.setExpanded("needs_attention", true)
        await settle(model)
        do {
            for n in try IPadSnapshot.write(model, page: "home", to: out) { print("wrote \(n)") }
            model.go(.task(1))
            await until("task #1") { model.taskDetail?.row.id == 1 }
            await settle(model)
            for n in try IPadSnapshot.write(model, page: "task", to: out) { print("wrote \(n)") }
        } catch { fail("cannot render: \(error)") }
    }

    /// Home and a task's page for the App Store sets (`AppStoreSnapshot`): `<device>-<orientation>-<page>.png`.
    @MainActor
    static func appStoreSnapshots(_ model: MonitorModel, _ out: URL) async {
        for _ in 0..<4 { _ = await step(model) }
        model.setExpanded("needs_attention", true)
        await settle(model)
        do {
            for n in try AppStoreSnapshot.write(model, page: "home", pushed: [], to: out) { print("wrote \(n)") }
            model.go(.task(1))
            await until("task #1") { model.taskDetail?.row.id == 1 }
            await settle(model)
            for n in try AppStoreSnapshot.write(model, page: "task", pushed: [.task(1)], to: out) { print("wrote \(n)") }
        } catch { fail("cannot render: \(error)") }
    }

    /// The phone's home, a task, a section and Landing, at the portrait or landscape phone sizes,
    /// light and dark (ImageRenderer, nothing on screen).
    @MainActor
    static func phoneSnapshots(_ model: MonitorModel, _ out: URL, landscape: Bool) async {
        for _ in 0..<4 { _ = await step(model) }
        model.setExpanded("needs_attention", true)
        await settle(model)
        let sizes = landscape ? PhoneSnapshot.landscapeSizes : PhoneSnapshot.portraitSizes
        do {
            for n in try PhoneSnapshot.write(model, name: "home", pushed: [], to: out, sizes: sizes) { print("wrote \(n)") }
            model.go(.task(1))
            await until("task #1") { model.taskDetail?.row.id == 1 }
            await settle(model)
            for n in try PhoneSnapshot.write(model, name: "task", pushed: [.task(1)], to: out, sizes: sizes) { print("wrote \(n)") }
            model.go(.section("needs_attention"))
            await settle(model)
            for n in try PhoneSnapshot.write(model, name: "section", pushed: [.section("needs_attention")], to: out, sizes: sizes) { print("wrote \(n)") }
            model.go(.landing)
            await settle(model)
            for n in try PhoneSnapshot.write(model, name: "landing", pushed: [.landing], to: out, sizes: sizes) { print("wrote \(n)") }
        } catch { fail("cannot render: \(error)") }
    }

    /// A task's page as the owner sees it, rendered to a PNG, plus a check that the plan parts the
    /// page draws carry no JSON syntax (the page draws only these strings).
    @MainActor
    static func taskPage(_ model: MonitorModel, _ args: [String], _ out: URL) async {
        guard let i = args.firstIndex(of: "--task"), i + 1 < args.count, let id = UInt64(args[i + 1]) else { fail("--task N") }
        model.go(.task(id))
        await until("task #\(id)") { model.taskDetail?.row.id == id }
        await settle(model)
        shot(model, out, "task-\(id)", size: CGSize(width: 1000, height: 2400), dark: false)
        guard let d = model.taskDetail, d.hasPlanView else { print("no plan view"); return }
        let v = d.planView
        var drawn: [String] = v.summaryParagraphs
        drawn.append(v.lead)
        drawn += v.steps
        drawn += v.files
        drawn += v.criteria
        for e in v.other { drawn.append(e.label); drawn.append(e.value) }
        let bad = drawn.filter { $0.contains("{") || $0.contains("\"summary\":") || $0.contains("\\n") }
        print("note: \(v.note.isEmpty ? "-" : v.note)")
        print("steps: \(v.steps.count) (\(v.stepsAreList ? "numbered " + v.stepNumbers.joined(separator: ",") : "paragraphs"))  files: \(v.files.count)  criteria: \(v.criteria.count)  other: \(v.other.count)")
        print(bad.isEmpty ? "no JSON syntax in the drawn text" : "JSON SYNTAX FOUND: \(bad)")
    }

    /// Render the real window content (AppKit-backed controls included) to a PNG.
    @MainActor
    static func shot(_ model: MonitorModel, _ out: URL, _ name: String, size: CGSize, dark: Bool) {
        let host = NSHostingView(rootView: RootView(model: model))
        host.frame = CGRect(origin: .zero, size: size)
        let window = NSWindow(contentRect: host.frame, styleMask: [.titled], backing: .buffered, defer: false)
        window.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
        window.contentView = host
        host.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.6))
        host.layoutSubtreeIfNeeded()
        guard let rep = host.bitmapImageRepForCachingDisplay(in: host.bounds) else { fail("cannot render \(name)") }
        host.cacheDisplay(in: host.bounds, to: rep)
        guard let png = rep.representation(using: .png, properties: [:]) else { fail("cannot encode \(name)") }
        try! png.write(to: out.appendingPathComponent("\(name).png"))
        print("wrote \(name).png")
    }
}
