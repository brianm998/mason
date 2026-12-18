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
