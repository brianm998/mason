# 2743: waiting ages ordinary work, and people's runs take a bounded share

Decision (proposed; the owner chooses the numbers and approves the protected paths): a successor
to 1323 that adds two bounded, off-by-default exceptions to the one queue order.

- **Aging.** With `age_step_s` set, a waiting request of ordinary task work orders by its
  tracker priority lowered by one level per `age_step_s` it has waited (floor 0: urgent). The rest
  of the tuple (band, the task's start, id) is unchanged. Landing, holding, debt and interactive
  ranks do not age. The waiter's explanation says "aged from normal to high (2 h per level
  waited)". Unset (the default): 1323's order exactly. Suggested value: 7200 (2 h).
- **Interactive share.** With `interactive_share` set (percent), a person's run (or a promoted
  outside request) is queued, never refused, when interactive holders would then hold more than
  that share of a machine resource (at least 1 unit) and a pipeline request waits for that
  resource. It waits with the cause `interactive-share` and sets nothing aside, so it holds no
  one up. With no pipeline request waiting, nothing is capped. Unset: no cap. Suggested: 50.
  A share of capacity was chosen over "N grants per hour" because it needs no clock state.
- Both are live limits: `mason resources limit age_step_s N` and `... interactive_share N`
  (saved in limits.kv; 0 turns it off).
- Aging measures from the request's own arrival (`since`), not from the task's start, so a task's
  start still orders among equals.

Not verified: the suggested values against real queue histories; the cargo tests were written
to run through `run_check`, nothing else was run by hand.

Proposed edit to CLAUDE.md, for the owner to decide: replace "Keep them few while tasks are
waiting" by a pointer to `interactive_share`, once it is set.

Coordinate: the nightly-red admission change changes admission, not grant order; mention aging
there. Trust: `crates/scheduler/**` and `crates/daemon/src/sched.rs` are in PROTECTED.
