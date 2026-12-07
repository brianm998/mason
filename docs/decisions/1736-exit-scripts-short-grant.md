# 1736: a split suite whose lease holds fewer units than it can finish on is not pushed

Status: placement change in `crates/daemon/src/remote.rs` (`execute_sharded`). No verdict logic, gate, limit or trust file changes.

## Cause

The test step asks for 1 to 4 runner units for `exit-scripts` (a flexible lease) and the run is split for what it was granted. `RunSpec::too_few_runners` refuses a spec built short (`shards_wanted` set by `split_for_grant`). But the lease can hold fewer units than the spec was split for when the push happens, and nothing looked again: `Grant::regain` asks again only when `Giver::short_of` says the lease holds less than `min(asked, granted)`, and a flexible lease granted 1 holding 1 is not short of that. The spec (4 shards) was pushed on one unit, and the `step_phases` rows read `granted 1`, `wanted 4`.

## Decision

After `regain`, `execute_sharded` calls `short_grant_why`: a flexible lease granted fewer units than `min_shards(wanted)` (half the shards) is not pushed. It goes through `wait_for_grant`, as `cargo-workspace` does: it waits on GitHub for at least `min_shards` units when this Mac cannot run it or has no fallback, then is split for them. Where `fallback = "local"` and this Mac can run it, the run is refused at placement with "granted N of M runner units; the suite needs at least K ..." and `run_or_fallback` / `run_retrying` take the local path as before (decision 1211).

Reruns of missing shards (task 1962) are untouched.
