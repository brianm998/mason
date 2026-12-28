# Exit scripts: census and migration plan (#2419, s2545)

This is the plan written by #2419, when nothing had been migrated. Since then it has been done in
part:

- #2881 deleted some wrapper and dead scripts (`crates/daemon/tests/it/exit_no_wrappers.rs`).
- #2882 moved the cargo lines of mixed scripts to `cargo-manifest.txt`.
- #2883 started the lint table, `lint.toml`.
- #2885 applied the rule change in section e.
- Scripts that only ran cargo tests have been deleted (see "Step 2" and "Loops and wrappers"
  below).
- A shared shell library, `scripts/lib/e2e.sh`, exists, and part of the `e2e` scripts use it.

The classes are `cargo-manifest` (only cargo test lines), `cargo+text` (cargo test lines plus
greps, formatting or gate calls), `e2e` (starts a daemon, binary, git repository, python, network
or tool; an upper bound, as the regex is broad), `text-lint` (only greps and file tests),
`wrapper` (runs other scripts or repo gates) and `dead` (checks nothing). The figures are in
`census.tsv` (built by `exit-census.py`, a regex classifier), one row per script on the tree;
count them there. The row counts in the sections below are those of #2419's census.

## a. One table-driven lint

`docs/exit-scripts/lint.toml`, rows `{id, glob, must_contain | must_not_contain | file_exists,
reason}`, read by one Rust test in a new `crates/daemon/tests/it/exit_lint.rs`. It replaces the
`text-lint` rows and the text half of `cargo+text`. The table is read from the base commit the way
exit scripts are (the `read` seam of `exitcov` `Ctx`), so P6 (gate scripts come from the base,
not the branch under test) keeps holding. The table and the test are gates and **must be added to
`PROTECTED`** (`crates/daemon/src/protect.rs`).

Greps to drop, not convert: a stage note is a record, not a behaviour. Every
`grep -q '^Summary: ' docs/stages/sN.md` and every check that a stage note or decision record
contains a phrase is dropped; `scripts/check-*.sh` already holds the note format. What stays as a
row: a source file must (not) contain a string that guards a behaviour with no cargo test, a
config key exists, a workflow runs a command.

## b. A manifest of cargo test names

`docs/exit-scripts/cargo-manifest.txt`, rows `sNNNN <package> <target> <filter>`, run or answered
by the cargo suite. It replaces the `cargo-manifest` rows and the per-file parsing of
`scripts/cargo-only.sh` (249 lines), which retires only once the check below holds.

"Selected means executed" (P8): for every manifest row selected, the cargo run log
(`MASON_CARGO_ONLY_RUN_LOG`, already teed by the daemon, #1584) must contain at least one
`test NAME ... ok` line whose name matches the filter, and none matching it that failed or was
ignored. A row with no matching `ok` line is a failure, not `PASS none`. Note that
`exitcov::executed` (`crates/daemon/src/exitcov.rs`) returns function keys from an llvm-cov
export, not test names; equivalence of names therefore uses the `ok` lines of the log, and
`executed` is used only to check that a changed file's functions ran. The manifest and its checker
are gates and **must be added to `PROTECTED`**; they are read from the base commit (P6).

## c. Shell only for end-to-end runs

The surviving scripts are the `e2e` rows that really start something. The number is below 512: the
regex also catches scripts that only use `mktemp` or `python3` for a grep. Each survivor gets a
measured weight, sources one shared `scripts/lib/e2e.sh` (setup, temporary directory, timeouts,
`wait_for` with a deadline and no fixed `sleep`; `scripts/lib/bounded.sh` is the start), and
none uses `sleep` (177 do now). New e2e logic goes to a cargo test in `tests/it/` where it can.

## d. Migration order

Every step is one owner approval for the whole batch (the files are PROTECTED): the proposal
lists the deletions in one table, with the equivalence evidence attached.

1. `dead` (5 files): delete. Equivalence: they run nothing (`s418.sh` is `exit 0`).
2. `cargo-manifest` (403): write the manifest, move the rows, delete the scripts. Equivalence:
   the sorted set of `test NAME ... ok` names from the cargo run before (scripts run whole) equals
   the set after (manifest rows run), checked by the P8 rule on the same tree.
3. `text-lint` (86): write `lint.toml`, delete the scripts. Equivalence: each row is run against
   the tree and against a mutated copy that breaks the string; the old script and the row must
   agree on both. Stage-note greps are dropped, listed in the proposal.
4. `wrapper` (34): delete once the called scripts or gates are in the manifest, the table, or
   `check-*.sh`; a wrapper of a surviving e2e script stays as that script.
5. `cargo+text` (296): split each into a manifest row and lint rows (steps 2 and 3 rules), then
   delete. Equivalence as in 2 and 3.
6. `e2e` (512): measure weights, move to the shared library, replace `sleep`, and drop the ones
   that are only a cargo test in disguise (a regex false positive moves to step 2).

## e. Rule change: stop adding one script per stage (applied by #2885, step F7)

A stage adds, instead of `scripts/exit/sNNNN.sh`: a cargo test in a new module of
`crates/daemon/tests/it/` (or the crate's own tests), or a row in `lint.toml`, or a row in
`cargo-manifest.txt`. A shell script only for a real end-to-end run, with a measured weight.
Changes that follow once the migration is in: `CLAUDE.md` lines 36-45 (the exit-script bullets:
`run_check` exit-script advice, "Don't add a line to weights.txt", the `not run` rule) and the
"How to work in this repository" footer (the exit-script requirement and `run-exit-scripts.sh`
gate) are reworded to name the three places. `CLAUDE.md` is PROTECTED: the edit is the owner's.
`scripts/run-changed-exit-scripts.sh`, `select-exit-scripts.sh` and `cargo-only.sh` are already
in `PROTECTED` (`protect.rs`), contrary to the task brief.

## Step 2: partly done

The `cargo-manifest` scripts that carried a valid `# mason: cargo-only` mark (522) were deleted
without manifest rows: each of their cargo lines names tests the cargo-workspace run executes
anyway. They are listed, with their cargo lines, in `deleted-cargo-only.tsv`. Their ids are not in
`cargo-manifest-retired.txt`, whose rows are still checked. The other `cargo-manifest` rows (loops
and wrappers) are left for a later task.

## Steps 1, 3 and 4: done (#3751, s3729)

The `dead`, `text-lint` and `wrapper` scripts are converted or dropped, listed in `converted.tsv`.
Step 5 (`cargo+text`) is left.

## Follow-ups

One proposal per step; the order and `--after` links are in the table. `crates/daemon/src/suites.rs`
is still one file (T4 has not landed), so paths here use it.

- `dead`: follow-up F1, delete the 5 dead scripts. No dependency.
- `cargo-manifest`: follow-up F2, manifest + P8 check + move 403 rows. After F1.
- `text-lint`: follow-up F3, `lint.toml` + test + move 86 rows, drop stage-note greps. After F2.
- `wrapper`: follow-up F4, delete 34 wrappers. After F2 and F3.
- `cargo+text`: follow-up F5, split 296 scripts. After F4.
- `e2e`: follow-up F6, weights, `scripts/lib/e2e.sh`, no `sleep`. After F5.
- rule change: follow-up F7, CLAUDE.md and footer edit. After F2 and F3.

## Not verified

The classifier was not run against a second tree; the other 1,313 rows
were not read by hand; no equivalence proof above has been run.

## Loops and wrappers deleted (#3790)

149 more `cargo-manifest` scripts are deleted and 22 kept with a class read by hand
(`kept-cargo-manifest.tsv`, decision 3480).
