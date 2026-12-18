# 2930: fixing the daemon tests that the merges of 2026-12-17 left red

Owner decision (2026-12-17): fix develop's red `mason-daemon` tests directly, outside the pipeline.
Rule used for each: fix the code when a merge broke intended behaviour; change the test only when the
behaviour change was the merge's purpose, and then the new assertion checks the new behaviour as
tightly as the old one checked the old.

| Test(s) | Cause | Merge | Fix |
| --- | --- | --- | --- |
| `recovery::*` (spent budget, same signature, no verdict hand-off), `recovery_lost`, `second_stage::*`, `auto_retry`, `auto_retry_changed` | A session that ends with no verdict now sends the task back to develop (twice) before the hand-off; the fake agent scripts one session, so these waited for a hand-off that never came. `Retried { auto: true }` also counted the ladder's retry | t2922 (decision 2842, `fallback.rs`) | `file_task_ladder_spent` files the task with the ladder's develop retries used up, so the hand-off is what is tested; the ladder has its own tests in `fallback_ladder` |
| `fail_cause::a_cause_about_the_code_is_not_retried` | `BaseRed` is retried once the freeze has lifted (#2921) | t2921 | `BaseRed` left the list of causes never retried; `a_base_red_failure_is_retried_when_its_project_is_not_frozen` asserts the new behaviour |
| `batch_flex_lease` | The units kept for landing (`gha-work`) cap non-landing requests; the test's batch owner was not ranked as a landing | `a248e3244e` (landing_units) | The test ranks its owner `.landing()`, as `landing.rs` does |
| `never_polled_restart::*` | `never_polled::pass` judged the restart by the real clock while its guard read the sweep's clock | `10f565eb7a` changed `silent_pass` only | `pass` uses `retry_task_at(.., now)` |
| `land_now_member_alone::*` | Two designs of Land now on one member merged: the first block of `land_now_outcome` hid the one that names the other members; `stop_running` now says the batch yields | t3030 with #2742 | One message that names the others and keeps `lands alone` and `--batch`; the assertion checks the yield text instead of `None` |
| `regression_set::a_red_regression_test_parks_an_immune_batch_naming_the_task` | An immune batch adds its regression suite to the verification itself, so a split probe did not run it, every half read green and the red task landed | decision 2756 with the split probes | `probe_suites` adds `regression` when it is among the red suites |
| `landing_new_tests`, `landing_fast_tier` (2) | Tasks whose testing was skipped or waived land in a batch of their own (#3011, #3025), so two never form one batch and the second waited out the window | t3011, t3025 | `max_size = 1`; the fast tier tests use one task that adds both joint files, which keeps the assertion on `matrix_events` |
| `config_census` | Two new test-only env names had no stated reason | t2758-era test additions | `HAND` rows in `config-census.py`; census regenerated |
| `test_timers` | Nine files with a landing window over 5 s | landing tests added 12-16/17 | Listed in `LONG_WINDOWS` with the existing reasons |
| `stage_notes_check::no_exit_script_still_greps_the_stage_note_summary` | `s3128.sh` greps the summary | t2941 | The grep removed (as #2880 did for the others) |
| `answer_tests::task_show_and_self_print_the_reviewers_verdict` | `{:<4}` on a JSON value ignores the width | t2941 | The value is turned into a string first |
| `regression_set::every_line_of_the_real_regression_file...` | `stage_notes_check::the_real_stage_notes_pass_the_check` listed twice | t3107 and t3108 | The second line removed |

Tests that were red only because the ones above held the world slots for 900 s (`landing`,
`landing_progress`, `landing_yield`, `landing_fix_lint_signature`, `batch_reopen_split`,
`restart_holds`, `land_now_one_member`, `module_list`) needed no change of their own unless the
decision's later note says so.
