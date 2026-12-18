# 2860: fold compatible daemon test targets into `it`

Decision: fold the four targets that need nothing process-wide (`landing_fast_tier`, `origin_rank`, `bundle_relaunch`, `stable_bundle`); keep the other 16 apart, each for the reason recorded in `crates/daemon/tests/it/standalone_targets.rs`. Rejected: folding `exit_runner_budget` and `git_spawn` (they do not link the daemon, so no link is saved). Follow-up: none.
