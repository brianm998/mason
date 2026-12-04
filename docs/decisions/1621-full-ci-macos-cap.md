# 1621: the full CI run's macOS legs have their own cap and yield to waiting tasks

Decision: macOS matrices of the full run use `max-parallel` from a separate `max_macos_runners` input (default 2; unset in the schedule, half the account's `gha-macos` ceiling, at least 1). When a task request waits for `gha-macos`, or the pool is at the ceiling, the run is dispatched with `macos=false` instead of being deferred.

- The Linux legs and the rest of the run are unaffected, so a missing macOS runner never delays the whole full test.
- The macOS legs run with the next full test that finds the pool free. A green run without them is not a macOS verdict; the row's `note` says so.
- Needs the owner's approval: `.github/workflows/ci.yml` and `sched.rs` are protected.
