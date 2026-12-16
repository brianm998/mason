# 2710: Close window forms the waiting group as a normal batch

Status: needs the owner's approval (`crates/daemon/src/landing.rs`, `crates/landing/src/plan.rs`
and `clients/features.toml` are protected).

**Decision.**

1. *Not Land now.* Land now is an override: a batch of one, suites skipped, a debt. Close window
   is a different control that only ends the wait: the group forms by the usual `select` (rank,
   lanes, apart-from, `max_size`) and goes through the usual verification.
2. *Caller-side window of zero.* `try_land` calls `form_batch` with `Duration::ZERO` for the
   first formation of a project with a close request, then clears the request. `form_batch` and
   `plan_groups` keep their signatures, so the preview cannot drift.
3. *All other rules hold.* A freeze keeps frozen tasks out of the group; a running batch that
   overlaps (or the `parallel` cap) still holds the group back, and the request stays until it
   forms. Nothing reopens the window for it.
4. *In memory.* The request does not survive a restart; the owner presses it again.
5. *The daemon decides who can press.* `can_close_window` is sent on the planned group, so no
   client reimplements the rule; clients add only `canAct`.

Not verified here: the tests ran only through `run_check`.
