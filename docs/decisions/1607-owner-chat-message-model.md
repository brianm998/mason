# 1607: the owner chat has one message model, live text, Stop and pushed updates

Decision: every owner-chat message is stored with a `kind` (`owner`, `agent`, `tool`, `edit`,
`plan`, `status`, `notice`) and a JSON `meta`, whatever the provider. The older `role` stays
(`owner`, `agent`, or `tool` for every other kind). Adapters report text as it is written
(`AgentEvent::TextDelta`, `AgentCaps.text_deltas`); the daemon keeps the turn's partial text in
memory only, serves it as `partial`, and pushes changes to subscribed sockets (`SessionUpdate`).
`POST /sessions/{id}/stop` cancels the turn and keeps the session.

Why: clients drew whole one-line messages and re-fetched on every header; file edits, the todo
list, model and token figures were dropped though the adapters report them; ending the session was
the only way to stop a turn.

Choices:
- The final `Text` is what is stored; deltas are never stored. Partial pushes are coalesced to one
  per 100 ms of wall time (`Throttle`); a stored message is pushed at once.
- A `tool` row and its `edit` row both exist (the adapter sends `ToolCall` and `FileEdit`); a
  client may fold an `edit` into the `tool` row before it.
- Codex gets no deltas: its captured `exec --json` stream carries each agent message once, in
  `item.completed`. `text_deltas` is false there.
- A `tool` row has no result excerpt: no adapter event carries a tool result yet.

Trust: no path in `PROTECTED`. Not verified: a real Claude or Codex CLI (the delta fixture is the
existing capture `real_partial_messages.jsonl`, no new recording could be made here); the clients.
