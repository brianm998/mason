# 2930: fixing the daemon tests that the merges of 2026-12-17 left red

Owner decision (2026-12-17): fix develop's red `mason-daemon` tests directly, outside the pipeline.
Rule used for each: fix the code when a merge broke intended behaviour; change the test only when the
behaviour change was the merge's purpose, and then the new assertion checks the new behaviour as
tightly as the old one checked the old.

## Fixed

| Test(s) | Cause | Merge | Fix |
| --- | --- | --- | --- |
| `recovery::*` (spent budget, same signature, no-verdict hand-off), `recovery_lost`, `second_stage::*`, `auto_retry_changed`, `auto_retry` (the "Push is rejected" test) | A session that ends with no verdict now sends the task back to develop (twice) before the hand-off; the fake agent scripts one session, so these waited for a hand-off that never came, and the ladder's `Retried { auto: true }` counted too | decision 2842 (`fallback.rs`) | `file_task_ladder_spent` files the task with the ladder's develop retries used up, so the hand-off is what is tested; the ladder has its own tests |
| `fail_cause::a_cause_about_the_code_is_not_retried` | `BaseRed` is retried once the freeze has lifted (#2921) | #2921 | `BaseRed` left the list of causes never retried; the new test `a_base_red_failure_is_retried_when_its_project_is_not_frozen` asserts `pass_retries == 1` |
| `batch_flex_lease` | The units kept for landing (`gha-work`) cap non-landing requests; the test's batch owner was not ranked as a landing | `a248e3244e` (landing_units) | The test ranks its owner `.landing()`, as `landing.rs` does |
| `never_polled_restart` (2) | `never_polled::pass` judged the restart by the real clock while its guard read the sweep's clock | `10f565eb7a` changed `silent_pass` only | `pass` uses `retry_task_at(.., now)` |
| `land_now_member_alone::land_now_on_one_member_lands_it_alone_and_the_others_keep_verifying`, `land_now_one_member` | Two designs of Land now on one member merged: the first block of `land_now_outcome` hid the message that names the other members | #3030 with #2742 | One message that names the others and keeps "lands alone" and `--batch`. One assertion changed: `stop_running(..).is_none()` became a check that the yield text contains "lands alone" and "verified again in a smaller batch" |
| `regression_set::a_red_regression_test_parks_an_immune_batch_naming_the_task` | An immune batch adds its regression suite to the verification itself, so a split probe did not run it, every half read green and the red task landed | decision 2756 with the split probes | `probe_suites` adds `regression` when it is among the red suites |
| `batch_reopen_split` | The script's check-then-touch let two tasks developed at once both make the suite red | flaky since it was written | `mkdir` is the atomic claim; no assertion changed |
| `landing_new_tests`, `landing_fast_tier` (2) | Red on develop only because #3011 made untested tasks land alone | #3011 | Nothing: #3130 (untested tasks batch with each other) restored the behaviour; the tests are develop's own, with #3159's reporting waits |
| `config_census` | Two new test-only env names had no stated reason | test additions of 12-17 | `HAND` rows in `config-census.py`; census regenerated |
| `test_timers` | Files with a landing window over 5 s | landing tests added 12-16/17, `landing_untested_batch.rs` (#3130) | Listed in `LONG_WINDOWS` under BATCHING |
| `stage_notes_check::no_exit_script_still_greps_the_stage_note_summary` | `s3128.sh` greps the stage-note Summary | stage-note Summary rule | The grep removed, as #2880 did for the others |
| `answer_tests::task_show_and_self_print_the_reviewers_verdict` | `{:<4}` on a JSON value ignores the width | reviewer summary lines | The value is turned into a string first |
| `regression_set::every_line_of_the_real_regression_file...` | `stage_notes_check::the_real_stage_notes_pass_the_check` listed twice | #3107 and #3108 | The second line removed |
| `module_list`, `landing_fast_tier` and others | Passed in the runs made here | | None needed |

## Not fixed (eight)

Each has a suspected cause only; none was confirmed.

- `auto_retry::an_outside_failure_is_retried_twice_and_the_third_stays_failed`: times out waiting for
  the third failure. Suspect the ladder seed interacts with the retry counting window, or the daemon's
  background auto-retry loop acts between the test's own passes.
- `landing::a_batch_of_five_lands_three_defers_the_mate_conflict_and_parks_the_culprit`: times out
  waiting for the other three to land. Suspect the red-search's early landing of sub-batches or the
  evidence credit (#2912) treating the culprit's half as already green, as the `regression_set` bug did.
- `landing_fix_lint_signature::a_second_different_lint_red_gets_its_own_fix_attempt`: times out
  waiting for the second fix attempt. Suspect the same untested-batching and risk-class changes (#3011,
  #3025, #3130) forming the batch differently from the test's world.
- `landing_progress::a_green_batch_never_split_reports_split_round_0_and_verify_round_1`: sees split
  round 1 where it expects 0. Suspect `batch_progress` state is process-global and keyed by batch id,
  so concurrent tests in one binary collide.
- `landing_yield::a_draining_update_stops_a_red_batch_between_runs_and_the_next_batch_reuses_its_results`:
  times out waiting for the closing note to say what it reused. Suspect the evidence credit changes
  (#2912) altering the reuse wording or what is reused.
- `recovery::a_session_that_ends_with_no_verdict_leaves_a_brief_that_mason_task_brief_prints`: `mason
  task brief 0` finds masond refusing the connection. Suspect the test's `panicking_daemon` is stopped
  by the ladder's new develop retry before the CLI call.
- `auto_retry_changed::a_second_identical_failure_on_the_same_head_and_base_is_not_retried` (passes
  alone, flips in a combined run): suspect the daemon's own auto-retry loop makes its first pass late
  under load and races the test's `pass`, so a retry is counted twice or left pending.
- `land_now_member_alone::land_now_on_a_member_says_which_members_keep_verifying` (passes alone, flips
  in a combined run): gets the generic "stops its remaining testing" message, so the hand-made batch
  row was not seen as open. Suspect the running coordinator or the start sweep finishes or abandons it.

## 2026-12-18

Same rule as above: code where a merge broke intended behaviour, the test where the change was the
merge's purpose.

| Test(s) | Cause | Merge | Fix |
| --- | --- | --- | --- |
| 64 `remote::tests::*` (lib) | A run whose grant holds no runner units and has no lease is no longer pushed; `Grant::test()` was `Grant::attached()`, which holds none | 4010ecbd88 (#3116, #3194) | `Grant::test()` holds units of both kinds; no assertion changed |
| `config_census::a_name_added_after_the_census_states_a_reason` | New test-only env name `MASON_NO_UNHELD_PUSH_TOKEN` had no reason | #3194 | `HAND` row, census regenerated |
| `test_timers::landing_windows_over_five_seconds_are_listed_with_a_reason` | `landing_size_rate.rs`, `project_ci_card.rs`, `untested_hotspot_batch.rs` have a window over 5 s | #3134, a CI card change, #3168 | Listed in `LONG_WINDOWS` with a reason |
| `landing_base_red_verdict` (2) | The lint tier writes one note per check it leaves out (`lint: fmt: no Rust in this batch ...`); `suite_error` took the first note of the suite, so the first error of a red lint read as that note | 985c513654 | `suite_error` reads all the suite's notes and skips those; unit test `suite_error_skips_the_lint_notes_on_checks_left_out` |
| `auto_retry::an_outside_failure_is_retried_twice_and_the_third_stays_failed` | The test moved the task's branch to make a retry due; landing sends a branch that moved after the self-guard approved it back to development | landing self-guard | The test moves the base tip (`new_base_tip`); no assertion changed |
| `landing::a_batch_of_five_lands_three_defers_the_mate_conflict_and_parks_the_culprit` | A batch in its red search leaves the line, so the second of the conflicting pair forms its own batch and may land first | a2ab41dc02 | Assertions changed (named in the commit): exactly one of the pair lands and the other goes back for `shared.txt`; the culprit's batch row lands both independent tasks and parks the culprit |

Red only under load: `update_now_abandons::update_now_abandons_a_red_batch_and_a_restart_does_not_reopen_it`.
The `nodes` binary run whole starved marmot's shared world slots and hung for hours; its tests were
run one by one.

### Not fixed

- `nodes::a_suite_that_must_not_leave_this_mac_never_takes_a_nodes_unit_while_it_waits`: fails at
  `nodes.rs:3678`, `want_of` for a `remote = false` suite is not `Want::Slots`. Suspect `want_of`
  or `node_for` after #3155 (4e6a5cd28d) or #3116; the value was not printed yet.
- `nodes::a_replay_takes_a_check_finished_on_a_node_and_attaches_to_the_one_still_there`: does not end in
  300 s alone; its GitHub twin takes 178 s. Cause not looked at.
- `landing_fix_lint_signature::a_second_different_lint_red_gets_its_own_fix_attempt`: fails alone. The
  split now puts `#0` on the base first; `#1` then gets one fix attempt (refused by the gate) and is
  sent back to develop without the second attempt the test expects. The fix attempts used to come
  before the split. Merge not found; candidates are a2ab41dc02 (red batch leaves the line) and the risk
  class and early-landing changes of 12-16/17. The test now reports the batch rows and splits when
  its wait ends (no assertion changed).

## 2026-12-18: red 1 of three

`nodes::a_suite_that_must_not_leave_this_mac_never_takes_a_nodes_unit_while_it_waits` failed on a
Mac (marmot) and passed on GitHub's Linux runner. Cause: the rule of decision 2632 ("a Windows or
Linux suite never runs on this Mac", `decide_here_or_off`, merge 3adc67b1cd of 2026-12-15) read
the project's default runner (`ubuntu-latest`) as the suite's own OS, and ran before the stay
rules, so a `remote = false` suite was placed on GitHub (`want_of` gave `PoolOrNode`, not
`Slots`). On a Linux host the rule says nothing, which is why the test was green there. Code
regression, not an outdated test: `remote = false` keeps a suite on this machine. Fix: when the
suite must stay (`shared_stay`), only a runner the suite names itself (`suite_runs_on`) counts for
the OS rule. New unit test `a_suite_that_must_stay_here_is_not_moved_by_the_projects_linux_runner`
(host OS given as a fact, so it holds on any machine). No assertion changed.

### Red 2 of three (2026-12-18)

`nodes::a_replay_takes_a_check_finished_on_a_node_and_attaches_to_the_one_still_there` (and every
test using `takeover_pair`) never finished on a Mac: it hung, it was not slow. Cause: the fixture's
project runner was `ubuntu-latest`; since decision 2632 (merge 3adc67b1cd, 2026-12-15) a suite of
another OS than the host is placed on GitHub and no node of the host's OS covers it. On a Mac the
first check therefore went to GitHub, which the test does not have, got "no result", and waited
again for runner units in `remote::wait_again` with its backoff, for ever. On GitHub's Linux
runner host and runner agree, so it passed there (178 s, mostly the node round trips). The test
was out of date, not the code: 2632 is intended. Fix: `takeover_pair` takes the runner that
matches the machine the tests run on (`spill_runs()`: `macos-latest` on a Mac, ubuntu on Linux).
No assertion changed. Run alone on marmot it passes in 5.5 s.

### Red 4 (2026-12-18): `auto_retry_changed::a_second_identical_failure_on_the_same_head_and_base_is_not_retried`

Passed alone on marmot, failed on GitHub's runner inside batch trees (2 retries instead of 1).
Cause: the attempt's fingerprint (`autoretry::fingerprint`, #2921) read the head of the task's
branch, which is empty while the task has no branch yet. The retry itself starts the develop
step, which makes the branch at the base tip; whether that happened before the next pass depends
on how fast the machine is. When it had, the head read `<base sha>` instead of empty, the
fingerprint differed, and the failure counted as changed: a second retry. Not a lock or a second
pass: the retry count is right once the fingerprints agree. Fix: a task with no branch is at the
base (the empty head reads as the base tip). New test
`a_branch_the_retry_itself_made_at_the_base_is_not_a_change` makes the branch between the passes:
it fails before the fix and passes after it, on any machine. No assertion changed.

### Red 3 (2026-12-18): `landing_fix_lint_signature::a_second_different_lint_red_gets_its_own_fix_attempt`

Not a code regression: the test never matched the flow it shipped with. It arrived with #3009
(merge eb1eaac99c, 2026-12-17; its stage note says the round flow was "only checked by
run_check"), was red at once, and at the branch tip it does not even reach the first attempt on
marmot. The flow in `landing.rs` around the ladder (fix, then blame, then bisect) is the same at
eb1eaac99c and now. In it, the fix attempt does come before the split, as the test expects:
attempt 1 is refused by the gate. What the test could not get is a second attempt. The batch of
two is red in lint only with both halves, so the split finds each half green alone; the clean half
(#0) lands early, and the other (#1) is run again on top of it ("the base moved since its probe",
#1396 and the early-landing rules), is red, and goes back to its task. That blame is the right
answer for a red that needs both halves, and nothing is left of the batch to repair, so no second
attempt can follow. A red that the split cannot reproduce is the only way a batch is repaired
twice; the fixture's red is, by construction, reproduced.
The change of #3009 itself (a different lint error is a different red, so `signature_with` keeps
the fix rung from skipping it) is pinned by its two `fixagent` unit tests, which pass. The
integration test now checks the order the code has, as tightly as the old one checked its own:
exactly one fix attempt recorded and refused by the gate, the clean half landed, the other sent
back, no second attempt. The test is renamed to say so
(`a_refused_fix_of_a_lint_red_lands_the_clean_half_and_sends_the_other_back_without_a_second_attempt`),
which replaces `a_second_different_lint_red_gets_its_own_fix_attempt`; the old test's two final
assertions (both tasks landed, two attempts) could never hold with the code that shipped with it.

## 2026-12-18 part A

`git_spawn::only_git_rs_spawns_git_directly` was red because 8ebc77fc9c added `tests_gone` to
`crates/daemon/src/suites/debts.rs` with a direct `Command::new("git")`. The rule (only the git
module spawns git) exists so every call gets the same environment and the local-config check; the
call is the code's mistake, not the test's. Fixed in code: the call goes through
`git::command_in`, with the same arguments and the same exit-code test. The test is unchanged.

`land_now_one_member::land_now_batch_still_skips_the_suites_for_every_member` (added by 3e37cdf5e8,
#3028) failed with `every member owes the stopped suites: [] / []` in some runs and passed in
others, with no merge changing the behaviour it checks. A suite is owed after Land now only when the
stop caught it running (`SuiteRun::Skipped`, then `note_stopped`); the test wrote the `go` file right
after pressing, so a run whose stop poll came second finished green and stopped nothing. The test,
not the code, was racing: the fixture script now traps TERM and writes `stopped`, and the test waits
for that file before it writes `go`. No assertion is loosened or removed; the wait is a condition,
not a duration.

## 2026-12-18 part B

### Red 5: `landing_crash::killing_the_daemon_at_each_landing_phase_of_a_batch_with_a_culprit_loses_and_repeats_nothing`

Merge: #3176 (4df02d1185, "Mark a queued task landed when its head is already on the base").
Only the points after the clean task was pushed failed (`batch_after_promote`, `land_before_event`):
the log showed the dead batch #1 unfinished and one task queued for the full 180 s of the test's
wait, which is `reopen::REJOIN_GRACE_MS`. Cause: after the restart the dead batch of `[0, 1]` is
offered for reopening and `decide` waits for both members to rejoin the queue. `form_and_start` now
calls `mark_queued_in_base` first; task 0's head is on the base, so it was marked landed with no
batch and never rejoined. The offer waited out its grace, then was dropped, and the batch row
that records "landed [0] parked [1]" never came. The code was wrong, not the test: #3176's note
says members of a forming or running batch are left to it, and an offered batch is the same case.
Fix: `mark_queued_in_base` skips tasks that are members of an offer of the project. Before it the
test failed in 2 runs of 2; after it, it passes in 3 runs together with red 6 and 2 alone. No
assertion changed.

### Red 5b: `landing_crash::ci_at::{pr_batch,host_queue}_batch_after_promote`

Merge: #3176 again. Not on the brief's list; found by running `landing_crash::` whole. A batch
that was promoting when the daemon died is not reopened (it may already be on the base), so its
tasks are queued again; the clean one is on the base, and #3176 marks it landed from the queue
with no batch. The test waited for the batch to show `landed [0]`, which the new path never
writes: the status says `1 marked landed: already on the base`. That is the merge's stated
purpose, so the check now accepts either line. Everything else the test asserts is unchanged
(the clean commit once on the remote, the culprit never landed and parked, nothing left on the
host, the clean task recorded as merged). The module passes whole, twice.

### Red 6: `landing_postland_revert::a_red_that_does_not_reproduce_files_fix_or_revert`

Merge: #3132 (3050dfd3fa, post-land run runs only what the landed range touched). The test lands
`a/x.txt` and expects the post-land run to run its flaky `integration` suite. Since #3132 the run
is the impact pick of the landed range, and the landing world's impact map maps `a/**` to `alpha`
only, so `integration` was not picked, the run was green with nothing run and no "Fix or revert"
task was filed (900 s wait). The behaviour change was the merge's stated purpose, so the test is
updated: its definition tweak maps `a/**` to `alpha` and `integration`, as `postland_narrow.rs`
does for its control case. The assertions are unchanged (landed, one fix task, nothing reverted,
no reopen).

## 2026-12-18 part D

Full CI run 50414273728 on a1ad6d7ace. Each of these was already red in the full run 50076788609
of 2026-12-17; none follows from the 21 tasks landed by hand. Each is a script that a merge left
out of date, and the change was the merge's purpose, so the script changes, not the code.

### `monitor-compose` / `monitor-compose-macos`: `scripts/exit/s13.sh` step 4

The `row:testing:1: offers [... "delete" ...]` line in both logs is not a failure. Step 2 plants a
`delete` offer to check that conformance catches it and prints the expected message
(`checkpoint-7.json ... conformance failed: 1 difference(s)`); the step continues and "3. every
feature is done" passes. No merge added a `delete` offer, and the conformance expectation is right.

The red is step 4: `monitor-tool: timed out waiting for a connection (connected=false ...)` on
Linux and `timed out waiting for a connection` on macOS (the SwiftUI tool, run first, fails the
same way), so it is not specific to Compose. Merge 554f1babd2 (2026-12-11) made the loopback
listener require `x-mason-secret`; both monitors read the secret from `owner.secret` beside
`daemon.json`, but only when found through a data directory. `--port N` gives `DaemonInfo(port)`
with no secret, so the daemon refuses the socket and no `welcome` arrives. Step 4 used
`--port "$dport"`. Fix: `--data-dir "$root/d"` for all six tool calls (the monitors and the
daemon are unchanged). Verified on marmot with the SwiftUI tool against the real daemon of step 4:
`--port` reproduces `timed out waiting for a connection`; `--data-dir` answers, cancels and skips.
The Compose half could not be run (marmot has no Gradle); it uses the same `Discovery` rule
(`Discovery.kt`), so it needs a CI run. `s18.sh` (`editor`) and `s64.sh` (`usage`) also pass
`--port` to the tools against a real daemon; they were not in the failed shards seen so far and
are left as they are.

### `s1174.sh`

Merge 51466c6b7b (Hosts page) moved `HostsSection(model: model` from `Pages.swift` to
`HostsPage.swift`. The script's first grep failed with no output. It now names `HostsPage.swift`.
On marmot the script passes, including `swift test --filter 'HostsTests|HostsSnapshotTests'`.

### `s1688.sh`

Merge e7e7f94a79 folded `bundle_relaunch` into the `it` target, where the module is
`#![cfg(target_os = "macos")]`. On Linux the four `--exact` lines match nothing and
decision 2657's shim reports `MASON-VACUOUS`. The script ran them unconditionally; they now run
under `[ "$(uname)" = Darwin ]` (as `s1174.sh` does for Swift), and the `# mason: cargo-only` mark
is gone because a marked script may hold only `cargo test` lines. The `mason-core` line still runs
everywhere. On marmot (macOS) all five pass. The census row for it is regenerated.

### `s2103.sh`

`owneraction::file` refuses a filing with no `summary` (9b316fbe6a, #2249, `NO_SUMMARY`), and the
script's scripted agent filed its owner-action task without one, so only the code task existed
(the daemon log shows only task #0) and the 90 s wait ended in "the agent did not file two
tasks". The fake agent's `file_task` call now carries a `summary`; the script's checks are unchanged
(two tasks listed, both by title, the session survives a restart). Reproduced on marmot before the
change; it passes after.

## 2026-12-18 part C

### Red 7: `adapter_registry::tests::every_registered_adapter_works_for_a_default_project`

Merge: b3f76ebcdb (the test's text, via the t3151 develop merges 3a5c07eed4 and 81fc07cc8e). The test
builds a project text ending `[agent_env]\nPATH = ...` and appended `claude_bin = "/x/claude"` after it,
so TOML read the key as an `agent_env` entry and `ProjectCfg.claude_bin` was None (left None, right
Some). The code is right and the test was wrong from the start. The key is now put before the text,
at the top level. The assertion is unchanged and as tight as before. It passes on marmot.

### Red 8: `config_census::a_name_added_after_the_census_states_a_reason`

Merge: #3244 (e5034b8751, "Keep a landing batch's checks on the node slot that built it") added
`MASON_SLOT_KEY`, and 042cecfccb regenerated the census with `none found`. The variable is the key of
the node slot a landing batch's checks reuse (`landing-batch-<n>`); the batch number exists only at run
time, so no typed default can hold it. A hand row in `config-census.py` says so and `census.tsv` is
regenerated with it. The test is unchanged.

### Red 9: `known_red_debt::the_same_test_red_with_another_message_goes_back_to_its_task`

Merge: #3138 (32d23997de, bounded search). `pin_red` asks the ledger whether the base is known red
for the failing tests, and when it is, `pin_sub_batches_bounded` returns `Pin::Base` with no run.
The check looked at the test names only. The ledger excuses by error (#2387), and a test red with a
different message than the entry records is not excused, so the batch was red, the shortcut called
it the base's and the search never found the culprit: the innocent task never landed. Not
load-dependent: on this tree the test fails every time (240 s wait on marmot, 900 s in CI) and passes
in about 7 s with the fix. The code was wrong, so it is fixed there and the test is unchanged:
`knownred::base_red_as_recorded` takes the ledger's `(test, error)` rows and the batch's own first
failure lines (`batch_red_tests::read`), and the base is known red only when every test's lines
match after `basered::normalise` (an entry with no error matches by name). A mismatch, or a batch
line that cannot be read, leaves the base `Unknown` and the search runs as before; the cost of a
wrong "no" is one probe. Its unit test checks the same, different, missing, extra-test and
no-error cases.

## 2026-12-18 part F

Five exit scripts left out of date by merges, red in full runs 50076788609 and 50414273728. None
needed a code change: each merge's change was its purpose. All were run on marmot before and after.

- `s759.sh` (`wanted PASS s001`): `run-changed-exit-scripts.sh` now calls `scripts/cargo-only.sh`
  (decision 2657), which the script's one-commit repo did not have, so bash's "No such file" line
  reached the exact comparison of the runner's output. The script copies `cargo-only.sh` too.
- `s2313.sh` (no output: a `grep -q` failed): 967d2128a4 (decision 2132) replaced the Home strip
  with the mini task graph and deleted `stripHoldDash`. The grep for it became `e.isHold` on the
  graph page plus a check that `stripHoldDash` is gone from the Swift sources. With swift here
  the script passes, including `TaskGraphGeometryTests`.
- `s2514.sh` (1 key generation, want 2): f4a47a9854 made the macOS key `minisign -G -E`. The count
  stays 2 and matches `-G( -E)?`.
- `s1064.sh` (`nix is in the Windows dependency tree`): e2f1fde650 made `mason-modlist` a
  build-dependency of the daemon; cargo builds those for the host, so `cargo tree --target
  x86_64-pc-windows-msvc -e build` shows nix (through the workspace-hack, which gates nix on
  `cfg(unix)`) on any unix host. `s193.sh` walks `-e normal,dev` (what is built for Windows: 0 nix),
  and a second walk for a Linux target must find nix (4), so the check is not vacuous. Marmot has
  no `rustup`; the run used a stub that lists the windows target. Whole `s1064.sh` passed.
- `s723.sh` (timed out waiting for task 0 to be landed): 59bb839c10 (decision 2343) holds
  `.github/workflows/**` and `.mason/**` for the owner in every project; the scripted agent edits
  both. The script runs `mason task approve-protected 0`; the runner-pool assertions are unchanged.
## 2026-12-18 part E

Six exit scripts red in the full runs 50414273728 and 50076788609. In each the code is right and the
script was out of date; no assertion was loosened and no check was dropped. No open task covered any
of them (#3157 is the daemon tests).

### `s1471.sh`

Its three `ci_schedule::` tests checked that a batch kept whole asks the schedule for a full test.
9a8728e292 ("Narrowing no longer depends on the last full test") removed that path on purpose and
added `nightly_no_narrow_gate.rs`, which checks the opposite as tightly: a red full test with an
unticketed job, one with no jobs on record, and none at all each leave the batch narrowed. The script
names those three tests in place of the removed ones; its `mason-core` `full_test::tests::` line stays.

### `s2279.sh`

`autoquarantine` is a module of the daemon library since e2f1fde650 (generated module lists), so
`cargo test --bin masond -- autoquarantine::` matched nothing and decision 2657 flags it vacuous. The
line now uses `--lib`; the same tests run.

### `s756.sh`

be2501ee21 moved `park_extra` from the definition to the project registration, so
`cargo test -p mason-definition park_extra` matches nothing. The line runs `-p mason-daemon --lib
park_extra`, which picks `park_extra_caps_tasks_in_agent_steps` and
`the_default_park_extra_is_half_the_limit`.

### `s2311.sh`

02420426b4 split `suites.rs`; `narrow_batch_tests` is now `suites::narrow::narrow_batch_tests`, so the
two required test names never matched. The script names the new path.

### `s2428.sh`

The `executed_proof_tests` module holds six tests (the starved-world and zero-count ones were added
after the script's `4 passed` check). The check says `6 passed`.

### `s2236.sh`

3f6902ba32 reworded the `usage-top-bar` description in `clients/features.toml` from "over one small
card per account" to "and one small card per account"; the script's first grep failed with no output.
It now greps `one small card per account`.
