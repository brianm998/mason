# 2806: Tier budgets, `tests:list` debts and a brake (amends 1667)

Status: accepted (task #2900, audit item N4); the trust edits below wait for the owner.

## Decision

Decision 1667's budget is per tier of the change, makes the deferred tests a debt, and has a brake.

1. **Tier.** The tier of a change is the highest tier (C0 over C1 over C2 over C3) among its paths
   by `.mason/tiers.toml`. A change with a C0 or C1 path, or with no manifest to place it, is never
   budgeted.
2. **Config.** `impact_budget` is a duration (every tier, as before) or a table,
   `{ c2 = "5m", c3 = "2m" }`; any other key is an error. The table budgets only the map's impact
   picks of a C2-only or C3-only change, in a task's test step. Tests in files the change edits, the
   unit tests of changed files, the smoke set, and tests the map cannot vouch for (unknown, stale,
   never measured) always run. `cargo-workspace` should set `c2 = "5m"`, `c3 = "2m"` and the brake; the definition check runs the deployed parser, which rejects the table form, so that edit follows once this lands (as for 1667).
3. **Debts.** The picks a tier budget defers become one open debt per task of scope
   `tests:list:<hash of the names>`; the names are in `deferred-tests.txt` in the task directory.
   The debt is paid by a green full test (the nightly or a whole batch) of a commit that holds the
   task's landed commit. A red leaves it open: the red run files its fix through the existing red
   path, and the next green of a base that holds the fix pays it. Landing keeps the full union; no
   batch is budgeted. The scalar budget keeps decision 1667 exactly: no debt.
4. **Brake.** `impact_brake = { map_age = "24h", stale_pct = 20, no_green = "36h", debts = 60 }`.
   While any condition holds (or its input is unknown) no budget applies and every pick runs. A key
   left out is not checked. A run that is not green (a red, a cut-off, one still running) neither
   counts as a green nor resets the clock, so an infrastructure loss moves the brake neither way.
   The step's note says when the brake is on and why.

The ceiling of 60 debts is a first guess, not measured: the open debts at the time of writing were
well under it, and a task defers at most one debt.

## Why this is not weakening a gate

Every deferred test is owed and still runs before the day's nightly ends, and the landing batch runs
the whole workspace. The brake takes the budget away when that backstop is stale. C0 and C1 changes,
where a miss costs most, are not budgeted.

## Trust

Edits `crates/daemon/src/suites/narrow.rs`, `suites/debts.rs`, `crates/testing/src/model.rs`,
the owner approves.

## Not verified

- No full run. The wiring in `narrow.rs` and `debts.rs` has no end-to-end test: the integration
  tests call the functions it uses.
- The fix ticket for a red deferred test is not a new path: the nightly or batch red that runs the
  tests files it as any other. A test that `settled_by` cannot place (no schedule, git history
  unreadable) leaves the debt open.
- `mason task show` does not list the debt count apart from the debt itself and the step note.
- `run_check` ignores the table form (only the task's test step budgets).
