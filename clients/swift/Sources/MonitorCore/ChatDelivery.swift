// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

// What becomes of a chat message on its way to masond (#3998): queued while there is no
// connection, put back in the draft when it was not sent or was refused, and, when the link
// dropped under it, looked up in the refreshed session before anything is done. A message whose
// fate is unknown is never sent a second time.

/// A message handed to the connection that is not yet both answered and seen in the transcript.
struct ChatSent: Equatable {
    var command: String
    var session: UInt64
    var text: String
    /// The newest row the transcript had at the send: only a later row can be this message.
    /// nil when the transcript was not loaded, so no row can prove it arrived.
    var after: UInt64?
    var wasWorking: Bool
    /// masond answered "accepted".
    var accepted = false
    /// Its row is in the transcript.
    var seen = false
    /// The connection it was sent on went away before an answer.
    var lost = false
}

struct ChatOutbox {
    var sent: [ChatSent] = []
    /// Text owed to the draft of a session that is not the one on screen.
    var held: [UInt64: String] = [:]
    /// The link came back and the open session has not been fetched again yet.
    var stale = false
    /// Fetches of a session that have not been answered, and whether an update was pushed since
    /// the oldest of them was asked: such an answer may be older than what the update said.
    var fetching = 0
    var overtaken = false
    var count = 0
    /// The paired daemon the above belongs to (its certificate fingerprint).
    var daemon: String?
}

extension MonitorModel {
    /// Known to have no connection (not merely before the first welcome).
    var chatLinkDown: Bool { !connected && (reconnecting || refusedStatus != nil) }

    /// Whether a new message joins the queue instead of being sent now.
    func chatWaits(_ s: OwnerSessionTranscript) -> Bool {
        s.working || chatLinkDown || chatOutbox.stale || !chatComposer.queued.isEmpty
    }

    /// Send the next queued message, if nothing holds it back.
    func flushChatQueue() {
        guard let s = ownerSession, !s.ended, !s.working, !chatLinkDown, !chatOutbox.stale,
              let next = chatComposer.turnEndedMessage() else { return }
        sendOwnerMessage(next.text, answers: next.answers)
    }

    /// The write gave up: no socket, or the send failed.
    func chatNotSent(command: String) {
        guard let i = chatOutbox.sent.firstIndex(where: { $0.command == command }) else { return }
        let m = chatOutbox.sent.remove(at: i)
        if !m.seen { giveChatBack([m]) }
    }

    /// masond's answer to a send.
    func chatAnswered(command: String, ok: Bool) {
        guard let i = chatOutbox.sent.firstIndex(where: { $0.command == command }) else { return }
        if ok {
            chatOutbox.sent[i].accepted = true
            if chatOutbox.sent[i].seen { chatOutbox.sent.remove(at: i) }
        } else {
            giveChatBack([chatOutbox.sent.remove(at: i)])
        }
    }

    /// An answer to a session fetch, made safe to show. masond answers commands beside its pushes, so
    /// a fetch asked during a turn can arrive after the update that ended it; put in place whole, it
    /// would bring back "working" and drop the last rows, with nothing left to correct it.
    func chatFetched(_ t: OwnerSessionTranscript) -> OwnerSessionTranscript {
        guard chatOutbox.overtaken else { return t }
        guard let shown = ownerSession, shown.id == t.id else {
            // The updates had no transcript to go to: ask once more for what they said.
            refreshOwnerSession()
            return t
        }
        return t.keepingUpdates(of: shown)
    }

    func chatFetchAsked() {
        if chatOutbox.fetching == 0 { chatOutbox.overtaken = false }
        chatOutbox.fetching += 1
    }

    /// The connection went: what was not answered is now of unknown fate.
    func chatLinkLost() {
        chatOutbox.fetching = 0
        chatOutbox.overtaken = false
        for i in chatOutbox.sent.indices where !chatOutbox.sent[i].accepted { chatOutbox.sent[i].lost = true }
        // A row already seen settles it.
        chatOutbox.sent.removeAll { $0.lost && $0.seen }
    }

    /// The connection is back: fetch the open session again.
    func chatReconnected() {
        chatLinkLost()
        guard ownerSessionDialog != nil else { return }
        chatOutbox.stale = true
        refreshOwnerSession()
    }

    /// Match sent messages to the transcript's rows, in send order, each row for one message.
    /// `fetched`: the whole session as masond has it now, so a lost message with no row did not
    /// arrive and goes back to the draft.
    func reconcileChat(_ t: OwnerSessionTranscript, fetched: Bool) {
        for i in chatOutbox.sent.indices {
            let m = chatOutbox.sent[i]
            guard m.session == t.id, !m.seen, let after = m.after,
                  let row = t.messages.first(where: {
                      $0.isOwner && $0.id > after && $0.text.trimmingCharacters(in: .whitespacesAndNewlines) == m.text
                  })
            else { continue }
            chatOutbox.sent[i].seen = true
            // That row is taken: an identical message sent later needs a row after it.
            for j in chatOutbox.sent.indices where j != i && chatOutbox.sent[j].session == t.id && !chatOutbox.sent[j].seen {
                chatOutbox.sent[j].after = chatOutbox.sent[j].after.map { max($0, row.id) }
            }
        }
        let missing = fetched ? chatOutbox.sent.filter { $0.session == t.id && $0.lost && !$0.seen } : []
        chatOutbox.sent.removeAll {
            $0.session == t.id && (($0.accepted && ($0.seen || fetched)) || ($0.lost && ($0.seen || fetched)))
        }
        if !missing.isEmpty { giveChatBack(missing) }
    }

    /// Put messages (of one session, oldest first) back where the owner can send them again. What
    /// was queued behind them comes too, so nothing overtakes them.
    private func giveChatBack(_ messages: [ChatSent]) {
        guard let first = messages.first else { return }
        var texts = messages.map(\.text)
        if ownerSessionDialog == first.session {
            texts += chatComposer.takeQueued()
            chatComposer.giveBack(texts)
            if !first.wasWorking { ownerSession?.working = false }
        } else {
            if let h = chatOutbox.held[first.session] { texts.append(h) }
            chatOutbox.held[first.session] = texts.joined(separator: "\n\n")
        }
    }

    /// Before the composer is thrown away: keep for this session what was queued, and a draft
    /// that holds text put back.
    func holdChat() {
        defer { chatOutbox.stale = false }
        guard let id = ownerSessionDialog else { return }
        let draft = chatComposer.holdsReturned ? [chatComposer.draft] : []
        let texts = (draft + chatComposer.takeQueued()).filter { !$0.isEmpty }
        if !texts.isEmpty { chatOutbox.held[id] = texts.joined(separator: "\n\n") }
    }

    /// The session is on screen again: its held text goes back into the draft.
    func restoreChat(_ id: UInt64) {
        if let h = chatOutbox.held.removeValue(forKey: id) { chatComposer.giveBack([h]) }
    }

    /// Session ids mean nothing to another daemon: paired with one (or unpaired), drop what was
    /// kept for the last.
    func chatBelongs(toDaemon fingerprint: String?) {
        defer { chatOutbox.daemon = fingerprint }
        guard let old = chatOutbox.daemon, old != fingerprint else { return }
        if ownerSessionDialog != nil { closeOwnerSession() }
        chatOutbox = ChatOutbox(count: chatOutbox.count)
    }
}
