# 2282: force a whole landing batch by count or age

Decision: `[[tier]] batch` may set `whole_every = { landings = N, max_age = "24h" }`. Either limit
makes the next batch run the batch and clients tiers whole, whatever the nightly's or the known-red
record's state. Age counts from the last whole run on the project: a forced batch or a full test
that ended green or red. With no run on record only the landing count decides.

The forced batch is recorded as a green `full_tests` row (trigger `batch`, the landed commit) under
the project's first full-test schedule, so `decide_full` and the status see it. Its passed tests lift
ledger entries and clear `suite_red` only after the batch has landed (`Pending::lift_after_promotion`).

A project with no batch and no whole run for `max_age` gets `run_whole` forced on the base tip, its
slots held at a landing's rank so it cannot be starved.

Alternatives rejected: gating narrowing on the last full test (removed in 9a8728e29 because it
stalled the queue); running the idle run below every task (it may never start).

Not done: the exit tier stays narrowed until Q13; base-red ledger refresh with Q2's error. Revisit
when Q2 lands.
