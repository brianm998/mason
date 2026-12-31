# MASON

The "How to work in this repository" footer on every pipeline task still applies (SPDX lines,
`git commit -s`, fmt/clippy/test (and the exit scripts a task adds), no weakening gates, owner approval for trust files).
This file adds what sessions keep tripping over.

## Read code from `origin/develop`

The pipeline branches every task from `origin/develop`. A session worktree may start from a local
`develop` that has drifted (on 2026-11-09 it was 5 ahead and 83 behind). Before you write up a
finding, a file:line or a ticket, read the code with `git show origin/develop:<path>` (or
`git archive origin/develop`), not from the worktree.

The running daemon updates itself from **GitHub** `develop`, not the local branch. A change is
live only after it is pushed. `mason update --check` builds and self-tests only; `mason update`
is what takes over.

A session that has to push to `develop` uses `mason push` from its worktree, never `git push`: it
lints, builds and tests the commit first (`docs/self-hosting.md`). `--override "REASON"` skips only
the tests and is recorded.

## Config edits

Apply an edit to a registration file (`~/.config/mason/projects/<P>.toml`) with
`mason project reload --project P`. Do not `launchctl kickstart -k` masond for it: every restart
re-queues the in-flight test steps. Restart only for a change to `path`, `base`, `remote` or
`[self]`, a new registration file, or a new build, and batch those.

## Tests

- After a long test run with failures, rerun only what failed: save the log, then
  `python3 -I scripts/rerun-failed.py <log> [--run]` (prints, or with `--run` runs, one
  `cargo test -p <pkg> <target> -- --exact <names>` per target, failed and world-starved tests only).
- Never rerun the whole workspace to check a few failures.
- A fix task titled `<test> fails on <sha>` or `` `<suite>` is red on <sha> ``: first read the test and the code it checks on `origin/develop` (`git show origin/develop:<path>`), and if develop already holds the fix (or the test was renamed), call `request_exploration` naming the commit, and change nothing.
- **No timing assertions.** They go red when the machine is busy, which it usually is.
- Deleting or renaming a test trips the weakening scan: in the same commit message, name each removed
  test and the test (or deleted code) that replaces it. At `submit_change` the trust reviewer judges
  the finding first: if it approves, the waiver is recorded and the submission accepted; if it objects,
  the submission is refused with its concerns. Ask the owner with the question key `weakening` only
  after such an objection, naming each removed test and its replacement and quoting the reviewer's
  concerns; a question about a change the reviewer approved is not asked. A waiver
  covers the removals it listed (file, kind, count), not the head: a develop merge or a commit that
  adds no new or larger removal keeps it, and a new or larger removal needs a new waiver.
- Clear a weakening finding yourself: for each removed test or assertion, add one that checks the new
  behaviour in the same file, so the scan has nothing to report. Ask for a waiver only when no
  replacement is possible.
- **Test fixtures must ad-hoc sign any binary they copy** (`codesign -s -`). If an unsigned
  Mach-O is deleted while macOS is scanning it, `syspolicyd` segfaults, and until launchd
  restarts it every new non-Apple process hangs at 0% CPU.
- Add a new file under `crates/daemon/tests/it/` for each stage's integration tests. The `it`
  target picks it up automatically.
- `pgrep -x masond` also matches the daemons MASON's own tests start. Stop a daemon by the pid in
  its `daemon.json`.
- If you add an exit script: `run_check` `build` and `unit` never run exit scripts: after adding or editing `scripts/exit/sNNNN.sh`,
  run `run_check` name `tests` with `tests: ["sNNNN"]` and get it green before `submit_change`.
- If you add an exit script: After adding `scripts/exit/sNNNN.sh`, run `python3 -I docs/exit-scripts/exit-census.py --out docs/exit-scripts/census.tsv`
  and commit the census with the script (the `exit-census` suite fails a script without a row).
- If you add an exit script: run `bash scripts/check-exit-guards.sh && bash scripts/check-exit-portability.sh` (shell only, allowed on this Mac)
  before `submit_change`; the landing `lint` tier runs them and one red parks the whole batch.
- If you add an exit script: Don't add a line to `scripts/exit/weights.txt` for a new exit script: unknown scripts weigh 60 and
  `record-exit-weights.sh` measures them; appending there makes batch-mates conflict.
- An exit-scripts `FAIL sN (not run: out of time; ...)` is not a failure: run the check again to
  continue (or resubmit unchanged and say so); never rework the change for it, and treat only
  scripts that ran and failed, and are not known red at the base, as yours. This is for a check
  or test step only: a landing batch whose runner ran out of time is held, not sent back, so a
  landing send-back never turns on a `not run` line and you do not resubmit unchanged for one.
- A `cargo-workspace` red whose only named failures are marked "not yours" (base reds with a fix task), and that GitHub cut at its 3600 s runner limit, is not yours: change no code for it; resubmit unchanged and name the fix tasks it waits on.
- A red outside your diff — a test binary that panics in its support code before any test runs (a helper missing from the prebuilt pack), a red only on one node (green on GitHub or another host), or a round cut at its time limit — is not yours: change no code, resubmit unchanged, and name the cause and the run in the submission.
- A red that also hangs or fails on develop and already has a fix task is not yours: make "Hold this task until #N lands, then resubmit unchanged" the recommended option of your card, naming #N, and set `wait_for: [N]` on that option so MASON holds the task until #N lands; never a code change or a waiver.
- `run_check` `build` and `unit` are cargo-only and select nothing for clients/swift or
  clients/compose: before `submit_change` on a client change, run `run_check` name `tests` with
  `changed: true` (it runs swift-clients/compose-clients on their node) and get it green.

## Stage notes and decision records

Hand-made stage and decision numbers must be reserved in `number_reservations` first. Also check
them against open questions on tasks, because an owner answer may already have used the number
(s61 collided with #27's 61/0041).

- Every new `docs/stages/sN.md` needs a line that starts with `Summary: ` (one sentence on what changed); run `bash scripts/check-stage-notes.sh` before `submit_change`, or `guards` sends the task back.

## Filing tasks

```
mason task add "<title>" --project mason --body-file F --explored [--priority high|normal|low] [--after N,M]
```

- Use `--explored` only when the body really is the plan; such a task starts at develop.
- Say how much testing the task needs: `--testing none|smoke|medium|full` (front matter `testing:` in a
  body; `docs/testing-levels.md`). Pick it from what the task changes (a typo in one label is `smoke`;
  landing's merge rule is `full`). An interactive agent asks the user before filing when it is not
  clear; an automated filer that cannot ask uses `medium`. `--testing-override` (exact level) is the owner's.
- Body: one paragraph on the problem, **Cause** with file:line on `origin/develop`, **Change**,
  **Coordinate**, **Trust** (paths in `PROTECTED`, `crates/daemon/src/protect.rs`), **Tests**
  (no timing assertions) naming the cargo tests that prove the change (package, target, `--exact`
  names; a new daemon integration test goes in a new module under `crates/daemon/tests/it/`), and
  **Exit test** naming the command that runs them: `run_check` name `tests` with `tests: [...]`
  giving those test names. A change that only alters text or wording, a colour, font, spacing or
  size, an image or icon, docs or comments needs no new test: **Tests** says `No new test: <reason>`,
  **Exit test** names the existing suites or checks that must stay green, and an existing test that
  asserts the old text is updated. Any other change first extends an existing test that covers the
  code; add one only when none fits, and test a behaviour once per implementation, at the lowest
  layer that shows it, not again in each screen that uses it. New logic and a fix for a real bug
  (a layout bug such as overlap, clipping or wrong wrapping is one) still need a test that fails
  without the change. A `scripts/exit/sNNNN.sh` is the exception, only for what a cargo test
  cannot do (driving several real binaries, building the clients), and the body says why. End with
  the "How to work in this repository" footer, copied from `.mason/task-footer.md`.
- Use `--after` only where two tasks change the same function or one needs the other's result.
- A body that says to start after #N (in Coordinate or anywhere) must be filed with --after N; MASON does not read the body, and the task otherwise starts at once and fails after three returns to exploring.
- A task for another project (e.g. `--project star`) uses that project's own format and has no
  footer.
- The shell is bash 3.2, so file a batch from a Python script, not a bash function with arrays.

## After fixing a pipeline problem by hand

When an agent session solves a problem directly that the pipeline should have handled (unsticking
a failed or held task, finishing or committing its work, editing config to get it moving), end by
asking the owner whether to file a follow-up task so it does not happen again elsewhere. Say what
the task would change. Don't ask again if one is already filed for that cause; name it instead.

## Sharing the machine with the pipeline

- An interactive `cargo` build or test in a worktree takes a `compile` slot ahead of all pipeline
  work. Keep them few while tasks are waiting, or develop agents' `run_check` calls starve.
- Steps never run macOS XCUITests, and nothing ever appears on the Mac's screen. Under
  `MASON_TASK` an `xcodebuild` shim refuses any run that would execute a `*UITests` bundle
  (exit 69), and a `caffeinate` shim drops `-u`. Screenshot work renders offscreen
  (ImageRenderer / cacheDisplay).

## Store

Store migrations (`crates/store/src/migrations.rs`) are append-only: steps run by index from
`user_version`. In a merge conflict there keep develop's steps first and put yours after them,
then append your hash to `crates/store/migrations.lock` (the `migration_lock` test says what).

## Shared structs

A field added to a struct that several crates build literally (e.g. `AgentCaps` in
`crates/adapter-api/src/lib.rs`) gets a `Default`, and those literals end in
`..Default::default()`, so branches still in flight build after they merge.

## Merge conflicts

- Add a new `[feature.<name>]` table to `clients/features.toml` right after the related feature's table, never at the end of the file: every client task appends there, so batch-mates conflict (#1649, #1690).
- A `[feature.<name>]` table in clients/features.toml whose clients differ (one "done", another "todo" or "na") needs `platform_reason`, and android "todo"/"na" its own `android_reason`; only the landing lint tier checks it (conformance features), so add them before you submit (#2193, #2206, #2216, #2218-#2220, #2251).
- A new `EventKind`: put its variant (crates/core/src/event.rs), its `encode`/`decode` arms and its `samples()` entry (crates/store/src/codec.rs) right after the kind it relates to, not after the last one; tasks that all append at the end conflict in every batch.
- A send-back that ends in "breaks code on the base: ..." means the batch's build was red. Read the build errors in the feedback. If they name your files or the flagged struct, fix them; if they name neither, resubmit unchanged and say which errors you read.
- A conflict in docs/config/census.tsv: take develop's file, then run `python3 -I docs/config/config-census.py` on the merged tree and commit its output; never hand-merge its rows.
