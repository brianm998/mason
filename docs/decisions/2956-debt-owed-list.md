# 2956: a debt records what it owes

A debt kept only a scope, so a repay task had nothing concrete to name. At skip time the daemon now writes `owed` (suites the scope names, narrowed by the impact map for the change; exit scripts the change adds or edits; `#[test]` functions the diff adds) and `head` (the task's branch head) on the debt. `after_landing` already records the landed commit on each open debt. `repay::body_for` turns each owed line into an acceptance criterion.

Why the diff and not `{tests_for_change}`: that pick is made on a runner from a built worktree; the skip happens on the coordinator, which only has git. The recorded list is therefore a floor (what the change itself added), and an empty list means the scope is owed.

Trust: `crates/daemon/src/suites/debts.rs` and `crates/store/src/migrations.rs` are protected; the migration is append-only and its hash is appended to `migrations.lock`.
