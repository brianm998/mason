# 2203: only executed tests are proof

Status: needs the owner's approval. It changes verdict logic (`crates/testing/**`, `crates/daemon/src/suites.rs`) and, in a follow-up, `.mason/mason.toml`.

## Cause

A suite run that executed nothing could be recorded as green with proof. The exit-script runner printed `PASS none` when it had no script, and `pass_regex = '^PASS (.+)$'` made that one passing test named `none`. The same held for `PASS sN (cached)` and the two `cargo-workspace` forms. A narrowed cargo run always had the smoke set's passes, so a pick that matched nothing was still `Proven`. `MASON_TESTS_ALREADY_RAN` was set after any cargo run that ended `Proven`, `Reused`, `Flaky` or `Excused`, narrowed or not, so exit scripts skipped their own `cargo test` lines for tests that ran nowhere.

## Decision

- The runner prints `NONE` (no `pass_regex` match) when it runs no script.
- `Suite.credit_regex` (testing crate) marks a pass line as credited. A credited case is listed but is not `executed()` or `passed()`, so `judge` never counts it toward `min_tests`. The exit suites in `.mason/mason.toml` must set it for `(cached)`, `(from cargo-workspace)`, `(deferred to cargo-workspace)` and the old `PASS none`; the running daemon rejects a definition with an unknown key, so that edit is a follow-up after this lands. Until then the `NONE` line already makes an empty run `NotSelected`, and the credited kinds still count as before.
- `run_suite`: no executed or credited case plus a `NONE` line is `NotSelected` (no evidence, task green or `note_passing`); only credited passes is `Reused` with a note naming the source and no new proof; executed passes at `min_tests` stay `Proven`. Any other vacuous run stays red.
- `exit_own_step` returns `NotRun` for an empty list, so the runner is not started. `EXIT_NONE` stays for the cargo-only helper and for base runs.
- Selected means executed: the test step's package narrowing records the libtest filters its pick names, without the smoke set (`Suite.selected_tests`). If every picked group is filter-only and no executed case matches one, the run is vacuous, and the existing whole-once path now also fires for `narrow_packages` suites.
- `MASON_TESTS_ALREADY_RAN` is set only after a whole cargo run that ended `Proven` (`cargo_suite_ran(outcomes, whole)`), beside a whole cargo run (`run_exit_beside`), and in `run_check` only for a run that was not narrowed.

## Not done

- A pick that includes a whole target or package gives no selected names, so the smoke set can still stand for it; telling its tests apart by name was not attempted.
- A selected name that ran as ignored is treated like one that did not run (vacuous when none ran); it is not made red on its own, and the "selected but no longer exists (stale map)" note is not written.
- Landing-batch narrowing (`narrow_for_batch`) does not set `selected_tests`.
