# 3093: a diagnosis keeps a transcript, has a view, and can be chatted with

Status: accepted (task 3291).

**Decision.** Every diagnosis session (task, cause, slowdown) appends the agent's messages and
tool calls to `<data dir>/diagnoses/<id>/transcript.jsonl` as they arrive. The runner's
`on_agent_event` hook is the source: the adapters' own raw `stream.jsonl` is in each adapter's
format and is not a client-readable log, so no second copy of it is made. A line is
`{id, at_ms, kind, text}` with `kind` agent, tool or status (the owner sessions' model); a text past
20 kB keeps its head and tail.

**Ids.** A diagnosis has no number until its row is stored, after the session. A running session
writes under `live-<ms>-<n>`; when it ends and a row exists for the task newer than when it began,
its folder moves to `diagnoses/<id>` and the key keeps answering with the number. This avoids
inserting a placeholder row (which would count against the per-task budget and show up as a
pending card). A session that ends with no row (a hand-off) stays under its key.

**Read.** `GET /v1/diagnoses/{id}[?after=N]`, `mason diagnosis show <id> [--follow]`, and a
DIAGNOSIS protocol view (`Subscribe.diagnosis`, additive; Swift file regenerated). The task's
`diagnosis_running` carries the live key, the address a client opens as `mason://diagnosis/<id>`.
**Chat.** `POST /v1/diagnoses/{id}/chat` (owner only) opens or returns the owner session about
the task, seeded with a marker line, the facts, the transcript so far and the verdict; read-only
unless the body says `write`. A running diagnosis is not stopped.

No store migration, no protected file changed. The monitors' pages are their own tasks.
