# 2601: Force is bound to a task head, ends after a time, and does not spread

Decision: a Force mark (`landing_flags`, kind `force`) carries the head the owner saw and an
`expires_at` (default 24 h, `force_ttl_h` in `[daemon]` of `daemon.toml`). The engine honours it
only through `Store::force_for(task, head, now_ms)`: kind `force`, matching head, `now < expires_at`.
Rows from before the binding have neither column and never count.

The route refuses Force with 409 for a task that has no submitted head (the queue's head, else the
task branch's tip). The response and the debt reason show the SHA and the expiry.

A member forced while its batch verifies no longer forces the batch. We built the first option of
the ticket, not the "force the whole batch and write a debt per member" one: the batch stops at its
next boundary through the existing yield path, its members go back in the queue as they were, and
the forced one gets a batch of its own (kind `force`); the others are verified in a new batch.
Reason: a force is the owner's decision about one commit; batch-mates never had it.

A mark is dropped when a task joins landing with another head, when it is read as expired or stale
by the queue, and when the task leaves landing with any verdict but Landed or Held. The task page
(`mason task show`, `force` in the task JSON) shows the SHA and the time left, or `expired`/`stale`.

Not done: the stop signals that cannot see heads (`Members::forced`, `BatchOwner::owner_stop`) use
`force_live` (bound and unexpired, any head). A mark that is bound to an old head stops a run that
the engine then does not treat as forced; the next time the task joins landing the mark is dropped.
