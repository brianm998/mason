# 1889: a recovered agent serves its socket before it waits for a session

Status: accepted (#2086)

A takeover restarts 13-20 agent jobs at once behind 8 `llm:claude` sessions. A session that is still alive needs its controller more than it needs a slot: the agent's tool call has a fixed reconnect budget, and a call that fails is replaced by a new one that folds the moved base in and reruns every suite.

Decision: for a recovered agent step, serve the contract socket and reattach first; take the session slot afterwards, ahead of new admissions (it already counts as waiting). A pause or owner reply stops only new work, not a running session. If a check begins while the slot is awaited, the agent stays parked without a slot. Without a live session the old order holds.

Consequence: a recovered agent may run briefly while its slot is queued (it is blocked only in the tool call it is making, not in the session count). Not changed: scheduler budgets.
