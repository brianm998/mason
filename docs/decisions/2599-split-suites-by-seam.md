# 2599: split suites.rs by seam, move only

Status: accepted by the task; lands only with the owner's approval (protected files).

**Decision.** `crates/daemon/src/suites.rs` (14,649 lines) became the directory
`crates/daemon/src/suites/`: `mod.rs` (the shared types, `run_suite`, `run_suite_observed`,
`requeue_units`, `OverRun`, re-exports), `run.rs`, `narrow.rs`, `judge.rs` (with `judge/base_red.rs`
as its submodule), `evidence.rs`, `debts.rs` and `full.rs`. Debts and the scheduled full test do not fit
the four seams the ticket named, so they have their own files. Callers still say `crate::suites::...`:
`mod.rs` re-exports every module with `pub use self::<m>::*`.

**Why.** A change to how a verdict is judged now shows up as a change to `judge.rs`, which is what the
owner needs to see.

**Trust.** `PROTECTED` already held `crates/daemon/src/suites/**` (added before this task), so every new
file is protected; a unit test and the exit test `suites_protected` keep it so.

**Not done.** `run_suite` and `run_once` are not split (they mix seams); a later task can. The ledger
is in `evidence.rs`, though the ticket also listed it with the full test.
