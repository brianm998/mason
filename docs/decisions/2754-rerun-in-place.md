# 2754: A sharded cargo run's immediate rerun is made on the machine that ran the failure

When a test failed in a sharded cargo run, the daemon dispatched a new job that rebuilt the
workspace on a fresh runner or slot and ran the failed tests again (about 39 compile-hours a
week; testing audit 2026-12-14, item R8).

**Decision.** `scripts/test-shard.py` runs a failed executable once more, in the job that
already holds the compiled binary: only the failed tests (at most 20, `--exact`, same libtest
flags, directory and environment), never after a timeout, never for doc tests or a binary that
cannot list its tests. It prints `test-shard: rerun in place: <name>: ok|FAILED` per name and
not the retry's libtest lines; the first run's `FAILED` lines stay and the exit status stays
non-zero. The daemon reads those marks before `rerun_failing`: a name that passed in place counts
as passed on the rerun (so it classifies as flaky, noted `passed on an in-place rerun`), one that
failed in place as still failing; only unmarked names are dispatched as before.

**Weaker, by the owner's approval.** A retry on the same machine is a weaker flake test than one
on a fresh machine (a fault of that machine repeats).

**Not weakened.** A failing test of the change's own files that passed in place is still run
`OWN_RERUNS` times with fresh dispatched reruns; base runs (`failing_at_base`, `run_on_base`) and
landing's rungs are unchanged; exit-scripts, doc tests, old runners and more than 20 failures
are dispatched as before.

Not verified: a real GitHub sharded run; the fixture and unit tests were run through `run_check`.
