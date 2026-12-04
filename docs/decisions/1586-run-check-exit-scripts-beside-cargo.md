# 1586: `run_check` runs exit-scripts beside the cargo suite

An unscoped or full `run_check` used to run its suites in one loop, so a develop check cost cargo-workspace plus exit-scripts (on #1568: GitHub checks covered about 16 of the first 24.7 hours). It now runs them at the same time, the way the test step does (decision 1572 and its 2026-12-03 amendment).

- Split when the check is unscoped or full, not a fast track, selects both suites, and the cargo suite is not carried from its green. `run_suites` is one pass function (`part`); the cargo part runs on a second thread, the exit part on the caller's, and a run again is a third pass.
- The test step's rules are reused, not copied: `MASON_TESTS_ALREADY_RAN` and `MASON_CARGO_ONLY_DEFER` on the exit run, `MASON_CARGO_ONLY_EXTRAS` on the cargo run. The one rule that had to be shared is which deferred scripts a cargo run did not answer; `suites::unanswered_in_log` reads it from a log with the logic of `settle_deferred`.
- An exit run that passes waits for the cargo part's answer. If a deferred script was not answered, or cargo did not cover the scripts (carried, or not run for the change), the exit suite is run again after the cargo suite. Neither that run nor the unanswered one records a green, and the reply says so. A red exit run is reported as it is.
- The reply reports each suite on its own, in the order cargo, exit. A cancel, a skip or a newer check stops both parts. The base is not merged in under the two runs.
- Not split: named tests, packages, the fast track, and a cargo suite carried from a green.
- Slots: both parts lease as before, so the `test-suite` limit bounds them as it does the test step's beside run. The owner is asked to confirm that this is what "no more slots than the test step" meant.

Owner approval needed: `crates/daemon/src/suites.rs` is protected (one added helper, nothing else changed) and `scripts/exit/s1596.sh` is a new exit script. No gate, limit or test was weakened: a run with unanswered deferred scripts is still never green. Narrowing what the selector picks is proposed in `docs/stages/s1596.md`, not done.
