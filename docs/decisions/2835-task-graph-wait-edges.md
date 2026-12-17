# 2835: The task graph draws a diagnosis wait as an edge of its own kind

Status: accepted (task #3059)

A failed task parked by a diagnosis ("wait for #N, then retry from <step>") is kept in the store's `diagnosis_waits` table, not in its blockers, so the graph drew no link although the daemon retries it when #N lands. `GraphEdge.kind` now has `"wait"` next to `"hold"`. Core gets `EdgeKind::Wait` and `GraphTask.waits_for`; the daemon reads `diagnosis_waits()` once per view and appends "waits for #N to land, then retries from <step>" to the failed task's status text and lists #N under its `needs`.

Like a hold, a wait never groups cards or moves a lane. It is deduped per kind, so a blocker and a wait on the same pair are both drawn. It ends with the wait row itself (cleared when #N lands). Clients draw it dotted (the hold stays dashed); a client that does not know `"wait"` draws a solid line, as before.

Not verified: the clients' drawing was not looked at on screen.
