# 3495: full-test reds are filed by cause

**Context.** A red full test filed one task per failed job group, at most `max_tickets`, and dropped
the rest. A shard is not a cause: one harness bug was spread over many shards while each shard's
task held unrelated failures (run 50953414719).

**Decision.** File by cause, drop none, and give every red confirmed by the rerun a ledger entry
with its fix task.

- A run that was not rerun (develop had moved on) files its cause tasks but writes no ledger entry:
  one failure is not a confirmed red.
- Flaky job groups are filed as before, in the slots the reds leave.
- A cause is already owned when an open task lists its scripts, names them in its title, or is their
  ledger fix. Job names no longer cover it, except for a job whose log names no test. So the older
  per-shard tasks do not hide a cause.
- "The last run in which those scripts passed" is the last green full test. A later red run may
  also have passed them, but a capped or cut-off log cannot show that, so the range may be wider
  than necessary and never narrower.
- "The next pass runs them first" means the exit-script coverage pass, the next thing MASON itself
  runs over those scripts.

**Rejected.** Ordering them first inside the CI full test: it needs a new workflow input and changes
to `ci.yml` and `run-exit-scripts.sh`, and a project whose workflow lacks the input could no longer
be dispatched.
