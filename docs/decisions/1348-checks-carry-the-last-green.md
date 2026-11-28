# 1348: checks carry the task's last green

Status: accepted (owner approved the change in the 2026-11-27 pipeline-health review).

## Context
After a send-back, an agent's first unscoped `run_check` re-ran everything the whole branch selects. Existing reuse is keyed on the exact tree (cmdreuse) or on cargo dep-info in a local target directory (reuse); a remote-mode coordinator has no target directory and every edit is a new tree.

## Decision
Remember, per task and suite, the tree of the last green check and the names that failed since. A later check selects by the files changed between that tree and now (restricted to the branch's own files, so merged-in base commits count only where they touch them), plus the failed names, plus the task's own exit scripts. Everything else is carried and the reply says from which run. `full: true` runs everything. The key is the tree diff, so it is the same in remote mode.

## Consequences
- A green is a claim about the whole tree resting on the earlier green, the delta's tests and the failed names. A change the impact map cannot see (a file no suite maps, or a test whose dependency is outside the branch's files, such as a base change to a file the branch did not touch) is not re-run; the test step and the landing batch still run their own selection.
- Greens are kept in the task directory, not the store; they are not shared between tasks.
- Not touched: crates/daemon/src/suites.rs and crates/adapter-api/src/contract.rs (protected). jobs.rs and a new module hold the change; select-exit-scripts.sh gains one env variable.
