# 1338: the duplicate-test-run question is not measurable from today's store

Decision: report the finding instead of adding a column or a reuse. `check_runs` has no
production writer (`put_check_run` is test-only) and holds no rows, so there is no
develop-run-to-test-step pairing to measure. No tree column was added, since it would sit empty.

- Whole-suite exact-tree duplicates are already skipped through `evidence`; narrowed runs
  (`{tests_for_change}`) keep no tree record, so their duplication is unknown, not zero.
- Reusing a green result stays the owner's gate decision (`reuse_green`, decision 0700); none built.
- The measuring step is a separate task: write `check_runs` from the develop `run_check` with a
  tree, then re-measure.
- Not verified: any duplicate share, slot-hours, red-after-duplicate count, catch-up-merge count.
  See docs/stages/s1348.md.
