# 1651: the Swift monitor's owner session is a chat view, with its logic in MonitorCore

Decision: the owner-session sheet is a `ChatView` (MonitorUI) that draws what MonitorCore's chat
types say (`Chat.swift`: `ChatMessage`, `ChatRows`, `ChatMarkdown`, `ChatDiff`, `ChatComposer`,
`ChatControls`, `ChatHeader`, `ChatChoices`, `SessionHistoryEntry`). It shows the model's open
session, so the sheet now and the Instructions dialog of #1624 later give it a session id and an
optional first message (`openOwnerSession(id, seed:)`) and nothing else. Every task page has a
Chat button; the terminal launcher is "Open in terminal".

Why: the sheet printed `role: text` lines and re-fetched on every header; it had no Stop, no live
text, no provider or model, nothing for tool calls and edits (#1620, #1621 had added all of it to
the daemon).

Choices:
- **Pushed, not polled.** `Subscribe.session` names the open session; `SessionUpdate`s are applied
  by row id. The header no longer re-fetches. A update whose `after` is past the newest row held
  (a gap) fetches the session once. The session is fetched once on open, after subscribing.
- **Working state is optimistic.** The daemon's `POST /messages` answers at once; the model sets
  `working` when it sends, so Stop and the queue work at once, and a pushed `working: false` is
  what ends the turn and sends the next queued message (one at a time, in order). A queue is
  dropped when the session ended.
- **Paste fence without intercepting paste.** SwiftUI's `TextEditor` gives no paste event, so the
  composer compares the draft before and after a change: only an insert of several lines that
  looks like terminal output (a prompt line first, or at least half the lines indented,
  `file:line:` references, build or test words, escape codes) is fenced. `Undo code block` restores
  the draft before it. Typed text is never fenced.
- **Tool rows have no result.** The daemon records none (decision 1607), so an expanded `tool` row
  shows the adapter's input summary only. An `edit` folds into the `tool` row before it.
- **Esc.** While a turn runs the Stop button owns Esc (`cancelAction`) and Close loses it; at
  rest Esc closes the sheet as before.
- **Task page.** `POST /tasks/{id}/owner-session`; a running step answers 409 `step_running` and
  the page asks "Chat anyway?" before sending `confirm`. The drafted message is placed in the
  composer only when the session was just created.
- **History.** The Active sessions panel gets a History entry (`GET /sessions?state=all`, ended
  ones) with Reopen (`POST /sessions/{id}/reopen`). The panel is still hidden when no session is
  open (its existing test), so History is reachable only while one is.

Trust: `clients/features.toml` (in `PROTECTED`) gains `chat-view`, `task-page-chat` and
`session-history`, Compose `todo` with the reason that #1625 builds it: needs the owner's approval.
The new exit script is `scripts/exit/s1661.sh`.

Not verified: `swift test` is refused in this session, so the new MonitorCore and offscreen
snapshot tests were compiled (`swift build --build-tests`) but not run here; the monitor job runs
them. The exit script's daemon half (monitor-tool chat against masond and fake-claude) was run
here and passed. The views were never looked at on a screen (nothing is shown on this Mac): scroll
pinning (a bottom sentinel's appear and disappear), Shift-Return and Up through `onKeyPress`, the
picker menu and `ImageRenderer`'s drawing of `TextEditor` and `Menu` are untested by eye. No real
Claude or Codex was used.
