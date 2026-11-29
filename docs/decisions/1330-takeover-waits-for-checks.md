# 1330: a takeover waits for running checks and test-step suites

Decision: `drain_within` waits for checks and test-step suites that have begun running, on every
placement, as it already did for landing batches. Checks and suites that have not begun wait at a
door (before queueing) while a takeover drains, so the wait ends instead of chasing new work.

- Owner rule of 2026-11-27: no update while checks are running. `update.rs` is protected; this
  is the change it asked for. The cap `takeover_wait_s` and "Update now" are unchanged and now
  list the checks they drop.
- The phase name stays `waiting for landing` so `update_now`, the monitors and the fleet code keep
  working; the text names checks as well as batches.
- A check waits before queueing, not after being granted a slot: a granted but gated check would
  hold slots the running check's next phase may need.
- #1051's replay stays as the fallback when the cap or "Update now" drops a check.
