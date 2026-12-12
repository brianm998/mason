# 2152: measure narrowing with a replay, not by landing rules

Task 2353.

## Decision

Test narrowing is judged by replaying landed tasks against the current coverage map
(`mason narrowing replay`) and by `mason check --explain`, which shows the per-test pick for a
diff. Both call the selector through `checkcmd::narrowed_explained` -> `scope` -> `affected`, the
path of the test step, so a rule change moves the measure without a copy of the rule.

## Why

A selector rule could only be judged after it landed; a dozen tickets in a week came from that.

## Choices

- Landed tasks are found from merge commits on the base branch, not the store: the diff
  (merge base of the parents .. tip) is exact and needs no new table or migration.
- A miss needs red + touched by the map + not picked. A red test the map says never touched the
  task's files is another task's doing and is not a miss.
- The replay runs on a scratch worktree per task, removed after it.
- `suites.rs` (protected) is not changed.
