# 2979: a debt is settled by its owed tests, green on any tree that holds the task

`settle_pass` closed a debt only when a whole suite had run green on the base since the task landed. Per-test greens (decision 2864, one green store from #3124) and the owed list (2956) were not read, so debts stayed open that later runs had covered.

Now a debt whose owed list names tests (`test:` lines) is paid when every one is green in the green store on some tree that holds the task's landed commit: the trees of `landed` and of the commits after it up to the base tip (`git log --ancestry-path`, at most 400). Greens may come from different trees and runs (post-land, nightly, another task's test step, a repay run). A red on the tree wins (the store already excludes it). A green name matches the owed name exactly or as a `::`-suffix, since the store names tests from the crate root.

`triage_backlog` runs once per daemon start from the debt-settle loop: it runs the ordinary pass (proofs, canceled tasks), closes as moot a landed debt whose owed list is only tests that no longer appear anywhere in the base tree, and logs the rest grouped by owed list (scope for older debts).

Not covered: `exit:` and `suite:` lines are not settled per test (no per-script green record exists); a debt with such lines is still paid by the suite proofs. Greens on trees outside the base's history (task branches) are not looked at. Moot-by-absence is a text search for the test's function name, so a renamed test is treated as gone.

Trust: `crates/daemon/src/suites/debts.rs` is protected; owner approval is needed.
