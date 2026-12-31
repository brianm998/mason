# NNNN: an answered card that waits is not a question

## Context
An option of a question can name tasks in `wait_for`; picking it keeps the task in
`needs_attention` until they land (task 4302). Only the alert and the wait sentence knew the owner
had answered, so the lists, counts, badge and card still asked, and owners answered again.

## Decision
- `deferred::waits` is the one rule for "answered and waiting". It reads the rows once per view
  pass; every place that counts or lists what needs the owner uses it.
- The task keeps its state. It is listed in the Queued section, where tasks that wait for other
  tasks already are, with a `held` badge. No new section: every client would have to learn it.
- A failed task with a deferred diagnosis answer stays in Failed, and is not counted or alerted.
- The card carries `DecisionCard.waiting` (option, tasks, text). The answer command takes
  `cancel_wait`. Both are additive: an old client draws the card as before, and an old daemon
  never sends the field, so no client offers to drop a wait it cannot.
- A wait that ends (the blocker will not land, or the card changed) is a question again.

## Cost
Each view pass reads the deferred answers once, and the card of each task that has one.
`task show` and the task list say "answered: option N, waits for #M to land" for such a task.
