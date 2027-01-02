# 4803: a low-risk diagnosis card applies at once

Status: accepted (task 5057; the owner approved the item on 2027-01-01)

## Decision

A diagnosis or cause card whose recommended option passes the screen of the owner-wait clock
(`owner_wait::takeable`, unchanged) is applied by the pipeline once triage has had its turn. It
does not wait `[health] owner_wait_window_h`. A `batch:` problem card does the same while the
problem still stands. `release:` cards never do.

The row records `applied_by = "pipeline"`. For 24 hours the owner may choose another option:
`mason task diagnosis <task> option <n> <k>`, or `mason project answer` for a `batch:` card.
The tickets the applied option filed are then canceled (unless landed or landing) and the task's
wait ends, before the chosen option acts on the task as it is.

## What still waits for the window

These pass the screen but were kept from automatic action before, so they are not applied at once:

- a retry while the retry loop has one coming, or a second retry for one failure signature;
- a failure that is the owner's own call (a rejected approval);
- a diagnosis an active challenge refuted;
- an option that queues a proposed task;
- a cause card whose recommended option leaves one of its tasks out.

Question cards are unchanged. `owner_wait_window_h = 0` turns this off with the rest of the clock.

## Trade-off

A wrong recommendation is carried out before the owner sees it. What it can do is bounded by the
screen (retry, file a ticket, wait, unblock, release a holder), and the owner can take it back for
a day. A retry already started is not undone; the chosen option acts on the task as it then is.
