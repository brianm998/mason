# 3535: a rolling full test beside the whole-run one

**Context.** The nightly full test is one run of dozens of jobs that is green only if all are; it
takes over 8 hours, jobs are cut at their 90 minute limit, and the reds of days arrive together.

**Decision.**

- Results are kept per test and system (`test_history`), from every run of a develop commit's own
  tree. A commit is fully tested when every test has a pass on it, or on an earlier commit with no
  change since to what it covers. This is offered beside the green rule, which stays.
- A `rolling` schedule runs, in one-hour slices on spare runners at debt priority, first what
  never ran or changed, then the oldest. An unchanged pass younger than 24 h is left alone; a red
  or unanswered test waits 6 h.
- It is its own schedule kind, kept out of `Spec::ci`, so nothing takes it for a full-test
  schedule.
- macOS runs only the scripts listed with a reason in `scripts/exit/macos-only.txt`, in the full
  run as in the rolling pass. The owner approves the list.
- Weights reach the workflow as a dispatch input, so no bot commits a weights file.

**Rejected.** Using `test_greens` (keyed by tree and pruned by age, with no commit per test);
committing `weights.measured.txt` from the daemon (a protected path, and a commit per refresh);
running slices on this Mac or a node (the task asks for spare GitHub runners only).
