# 2651: a testing pause sets the batch size and suspends forced whole runs

Status: needs the owner's approval (`landing.rs` is protected; it decides what runs before landing).

**Decision.** While a project's testing pause is on, batches form at the pause's recorded
`batch_size` (default 32) instead of landing.toml's `max_size` (and the recent-red shrink), and
`whole_every` forces no whole run. The pause owns both overrides, so nothing in
`.mason/landing.toml` is edited and nothing has to be undone: the pause ends by hand or at its
expiry and the file applies again. The size is stored as a column of `testing_pauses` (a new
append-only migration) rather than in the event, so the event codec is unchanged.

**Why.** On 2026-12-14 the same effect took two pushes to landing.toml that were undone by hand.
`pr-each` mode keeps its size of 1.
