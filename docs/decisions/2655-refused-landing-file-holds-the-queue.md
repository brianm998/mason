# 2655: a landing file the running build cannot read holds MASON's queue

Status: needs the owner's approval (`crates/daemon/src/landing.rs` and the update gap are
protected or gate-adjacent).

**Decision.** For MASON's own project a refused landing configuration never fails a task: the
queue is held with the `config-refused` alert whether or not the update check has seen the newer
build, and the check is refreshed at once. An urgent update for that reason skips
`urgent_min_gap_s`. Tasks an earlier build failed with `landing is not configured` are retried
from landing when the file reads. Other projects keep failing their tasks, with the file and key
in the reason.

**Why.** The race between a push that changes the file and the update check is the normal case.
A failure of `CodeOther` is never retried by itself, so 28 tasks needed hand retries.

**Cost.** A genuinely broken own file holds the queue until fixed instead of failing tasks; the
alert says why.
