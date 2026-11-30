# 1400: new tests are repeated before they land

Decision: an optional test-step gate, `repeat_new`, with a step key `repeat_new = "report" | "enforce"` (default report). MASON turns it on in report mode in a later change, once the running daemon knows the keys: until then it refuses a definition that names them, so this change leaves `.mason/mason.toml` alone.

- Repetitions by duration (10, 5, 3, 2, none above 5 min), at most 200 new tests, a 10 minute ceiling. A larger change is skipped whole, not cut to 200: a partial pick would look like coverage.
- No duration means no repetitions, since nothing then bounds the cost.
- A test is flaky when it fails any repetition after passing the suite's run. A test missing from a repetition did not run: never a pass, never red.
- The ceiling counts running time only, so a busy queue does not use it up.
- A narrowed suite is not run whole at the base to find new tests: for MASON that is a 22 to 35 minute run per task. It reads the diff instead (as the fast track does, #812) unless a baseline is already stored.
- An `enforce` red takes back the suite's stored green for the tree and marks its reuse targets red, so a later round cannot skip the run that would repeat the test again.
- Quarantined tests are left out: they already decide nothing.
- Report mode first. Moving to enforce is a later change of `.mason/mason.toml`.

Needs the owner's approval: verdict logic (`crates/testing/src/gates.rs`, `crates/daemon/src/suites.rs`), the gate list (`crates/definition`) and the exit scripts and weight under `scripts/exit/`.
