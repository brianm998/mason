<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Config and environment census: plan (#2424)

Data: `docs/config/census.tsv`, 510 rows (273 config rows of the pub structs in
`crates/daemon/src/config.rs`, 237 `MASON_*` names found in .rs, .sh, .py, .yml, .toml files).
Made by `docs/config/config-census.py` (`python3 -I`; `--check` tells what is missing). The
script lives under docs/config/, not scripts/, because `scripts/*.py` is PROTECTED.
Columns: `name kind "read at" "set by" default affects "stated reason" proposal`. `read at` lists
files only, never `path:line` (production files first, then tests, each file once, joined by
", "; the reads, or the sets when nothing reads it). A line number moves whenever anything above it
changes, so a line-bearing census rewrote dozens of rows and conflicted nearly every pair of task
branches (landing batch #1590 sent back 19 of 32). A row now changes only when a name, its kind,
its files or its doc text change, and rows stay sorted (config rows in file order, then
variables by name).
This task changes no behaviour. Rows whose stated reason says "checked by hand": **80** (the
script's HAND tables plus the DaemonConfig fields, which have no TOML key). Every other row's
`affects` and `proposal` is a keyword guess. 154 rows state "none found" as their reason.

## 1. Deletion target (the owner confirms N and M)

Proposed: **N = 20 config keys and M = 43 `MASON_*` variables** gone from the production
surface by 2027-03-01. Rows behind it:

- **delete**: none could be proven dead by the scan. The 27 config rows whose `set by` is
  "unknown (no key literal)" are the candidates; the first deletion batch (#2638) reads each one
  and lists the proven ones. N = 20 assumes most of them go. Names found only in comments are
  candidates for M the same way.
- **merge**: `MASON_AS` into the principal of P2's plan (one source of authority, not a header
  and a variable).
- **test-only** (41 variables, proposal `make test-only`): read in production code, set only
  by tests or exit scripts. Hand-checked: MASON_CPU_FILE, MASON_DISK_FILE, MASON_DISK_EVERY_MS,
  MASON_HOST_GRACE_MS, MASON_LAUNCH_FROZEN_MS, MASON_ADHOC_EXIT_START, MASON_TEST_MIN_WAIT_S,
  MASON_NODE_CLI, MASON_NO_OPEN, MASON_GIT, MASON_NODE_SECURITY_BIN, MASON_NODE_SESSION, MASON_NODE_SIGNING_PASS_FILE, MASON_TEST_HOLD_BEFORE_FINISH. The rest are the scan's guess.
  They move to one `MASON_TEST_CONFIG` file path read only under `cfg(test)` or a test feature
  (#2640), so a step's environment cannot set a gate in a production daemon.
- **retired by T2's plan** (6): the `MASON_CARGO_ONLY_*` family (BUDGET_S, CARGO_ARGS, DEFER,
  EXTRAS, PASSED, RUN_LOG) goes when T2's manifest replaces `scripts/cargo-only.sh`. Not
  proposed separately.
- M = 43 is 37 test-only + 6 retired. Config keys have no test-only group yet.

## 2. The rule for new keys (#2637)

A config field or `MASON_*` name with no row in census.tsv fails
`crates/daemon/tests/it/config_census.rs`, as `unused_keys.rs` does for suite keys. After that
check lands, a new row must state a reason that a typed default cannot cover; `none found` fails
for a name added later. `docs/config/census.tsv` is added to PROTECTED, so a new row and its
reason need the owner's approval. This first version only counts the rows without a reason and
prints the number; it does not fail on it.

## 3. Gate-affecting variables (input to R9 and R10)

A step must never be able to set these; the daemon sets or strips them:

- Readings and timers of gates: MASON_CPU_FILE, MASON_DISK_FILE, MASON_DISK_EVERY_MS,
  MASON_HOST_GRACE_MS, MASON_LAUNCH_FROZEN_MS, MASON_ADHOC_EXIT_START, MASON_TEST_MIN_WAIT_S.
- Trust: MASON_AS (identity, see P2), MASON_TASK (the xcodebuild and caffeinate shims key on it),
  MASON_GITHUB_TOKEN (a credential), and the `test_env` key of a project (`ProjectCfg.test_env`
  puts variables into every run).
- Daemon-to-child flags: MASON_TESTS_ALREADY_RAN (a step that sets it skips the tests), MASON_STEP,
  MASON_STEP_KIND, MASON_BASE.

#2641 pins these; #2639 handles merges.

## 4. Follow-up tasks (each one review sitting; all proposed)

- #2637 new-key check and PROTECTED entry for census.tsv.
- #2638 delete batch 1 (at most 15 names; owner confirms N and M first).
- #2639 merge batch 1 (MASON_AS and any key the delete batch finds duplicated).
- #2640 one MASON_TEST_CONFIG for the test-only hooks (gate ones first).
- #2641 pin the gate variables out of a step's environment (R9, R10).
- #2642 DESIGN.md Part 1 pointer for T5.

Start them after P2, P4, R9 and R10 settle, since those add and remove variables.

## 5. Delete batch 1 result (#2638)

The owner confirmed **N = 0 and M = 0**: nothing is deleted in batch 1. No row is marked `delete`.
The 27 config rows whose `set by` is "unknown (no key literal)" and the 59 rows whose `set by` is
"not set in the tree" are not proven dead: a key can be set by a user's own file, and a variable
can be set by an operator outside the tree. Each stays `keep` (or its existing proposal) until a
later task shows no reader. The census is unchanged. See decision 2431.
