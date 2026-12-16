# 2759: a freed slot goes by priority, then dependents, then age

Decision: when a slot opens (under `max_in_flight` or for an LLM session), the queued task admitted is the one with the lowest `(tracker priority, most queued dependents first, effective start, task id)` (`blockers::AdmissionKey`). Dependents are the queued tasks that wait on it, directly or through other waiting tasks (`blockers::queued_dependents`; proposed and deferred tasks are passed through, not counted). The effective start is the task's first admission, or its filing for a task never admitted. The queue views sort by the same key, so the monitor shows the order the daemon admits in.

- Owner request 2026-12-16. Replaces 1345's flat credit for admission: among equal priorities, a task more tasks wait on now goes first whatever its age, and one with more dependents goes ahead of one with fewer. 1345's `[order] unblock_credit_s` still applies to the resource requests of tasks already running (`mason_scheduler::Rank` is unchanged).
- A task held for another reason (file hold, check hold, pause) does not keep a freed slot for itself: the next eligible task takes it.
- Dependent counts are taken once per admission pass (`blockers::queued_dependent_counts`), not one walk per candidate.
- Not verified: behaviour on the live queue.
