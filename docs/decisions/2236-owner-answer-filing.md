# 2236: an owner's choice on a card files as the owner

Decision: a `file_task` the owner picked on a decision card is filed with trust `Owner`, so `[self]` per_week, max_open and max_steps do not hold it; those caps exist against agents flooding the queue, and here a person chose the filing. Duplicate checks, proposal per-task and per-day caps and the rollback cooldown stay. Triage, expiry and automatic applies keep every cap. The actor is passed to `apply_args_by`, not inferred.

A refused answer leaves the card pending, names the actions that ran and those that did not, and stores the text as `last_refusal` on the diagnosis row so a monitor can show it after a reconnect; the next answer clears it.

Unverified: a run against a real daemon with a real agent, and the Swift/Compose clients.
