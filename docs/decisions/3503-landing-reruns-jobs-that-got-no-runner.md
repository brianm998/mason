<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 3503: landing reruns only the CI jobs that never got a runner

**Context.** When GitHub finds no runner for one job it cancels it. Landing called that
infrastructure and ran the whole CI again, and a second miss held the batch, although every other
job was green.

**Decision.** In the CI wait, before a red is returned: when every failed job is infrastructure
with the reason `never got a runner` (`ci_infra::all_never_got_a_runner`), landing reruns the
failed jobs of each red run that counts for the ref (`red_attempts`, then `rerun_failed_jobs`)
and goes on waiting on the same run and candidate branch. At most 3 times per wait. After that,
when the rerun is refused, or when the CI cannot rerun, the red is handled as before. Any other
failed job means no rerun here. A green still needs every job of the run to pass.

**Old results.** The attempt numbers asked to rerun are kept with the count. A red that still
shows one of those attempts is the old result: the wait goes on and no rerun is used.

**Restart.** Count and attempts are columns of `batch_ci`. A reopened batch waits on the recorded
run again instead of pushing a new one; a new wait starts from zero.

**Time.** `timeout_s` and `stuck_after` count again from each rerun, so a rerun is not cut off
because the first attempt used the time. The total is bounded: at most 4 times `timeout_s`. A
rerun job that waits for a runner past `stuck_after` is treated as any queued run is: the whole CI
is dispatched again once per batch (s1470). That gives up the green jobs; left as it was.

**Command CI.** `[ci] rerun` is a new optional command (`MASON_RUN`). The status of a red run may
add `norunner: <jobs>` and `attempt: <n>` lines. Without `rerun` nothing changes.

**Not done.** A release also asks GitHub for the "not acquired by Runner" annotation (3455), so
that a queued job an owner cancels is not rerun. Landing does not: the task asked for the reason
alone, and before this an owner's cancel ran the whole CI again anyway. Cancelling a landing run
whose jobs have not started can therefore rerun them, up to 3 times.
