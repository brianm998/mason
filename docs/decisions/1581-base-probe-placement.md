# 1581: the base-red probe is placed like the task's suite

**Context.** The base probe built and ran the suite on the coordinator whatever the placement mode, and a remote-mode project's test binaries ran on this Mac during a T2 watchdog reset (2026-12-03).

**Decision.** `profile` uses `who.place(suite)`: off-machine means no local build, no local compile or test slot, and the build is part of the remote command, as for the task's own suite. `env_up` and the worktree setup stay as the task's suite does them. A suite with `remote = false` stays here. Judging is untouched.

**Rejected.** Leaving the probe local and skipping it in remote mode: the comparison would be lost, and a red the base also has would be charged to the task.

**Left local on purpose.** `run_on_base` (its command has no build) and `run_new_tests_at_base` (uncommitted copied test files).

**Not verified.** No live GitHub run; the fallback-to-local path of `run_hosted_resuming` runs without the build; `BASE_RUN` is held during a remote wait.

**Trust.** `suites.rs` is PROTECTED (a comment only); `base_red.rs` changes where the probe runs, not how its result is judged. Owner approval needed.
