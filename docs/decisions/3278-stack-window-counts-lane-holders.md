# 3278: the stacking window counts lane-holding batches only

Decision 1446 (speculative landing queue) and 2879 (`speculate = 2`) stand. `Landing::stackable`
now counts only running batches that still hold their lane, the set `plan::holding_lane` uses:
a batch in its red ladder, repair or split (`State::searching`, #3022) does not use a window
slot. Nothing stacks on a batch that went red (`Link::failed`) as before.

A batch reopened after a takeover is reopened in its first verification, which runs the same
code that inserts a red batch into `searching`, so its lane release survives a takeover; no
reopen change was made. Not verified: whether live batch #2021 was in that set.

The queue wait text names the oldest unfinished batch that still holds its lane, else "waiting
for the batch window". Unit tests are in `crates/daemon/src/landing.rs`; the integration tests
the ticket named were not written (a held-open red ladder needs a harness the suite lacks).
