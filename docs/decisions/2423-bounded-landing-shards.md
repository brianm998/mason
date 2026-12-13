<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2423: a landing batch's big narrowed pick is split, within a bounded width

Status: accepted.

A landing batch's cargo-workspace run is the queue's serial bottleneck (one batch lands at a
time). Batches 1508 and 1512 picked more than a thousand tests and ran them on one GitHub runner,
which cuts a run off at 60 minutes: 1508 was cut off twice and held.

Cause: from 2026-12-12 (the gate scripts, decision 2275) the suite's `dev_shard_command` names
the shard script through `${MASON_GATES:-.}`. `remote::shard_command` read any `{` in it as a
placeholder nobody filled in, so no narrowed run was split on GitHub, whatever the estimate said
(batch 1505 noted "split across runners: estimated 25 min" and ran as one job). `unfilled` now
tells a `{placeholder}` from a shell `${...}`.

Decision:

- A landing batch's narrowed pick is split when its estimated time is over 15 min (as before), or
  when it has no estimate and is big: it names a whole crate (`-p X` with no target flag), the
  daemon's `it` target, or more than 100 name filters. A small pick, or one with a short
  estimate, stays on one runner. A task's own checks are not changed by the big rule.
- A split landing run has at most 4 shards, whatever the suite's `shards` (8 for the whole run).
- It starts at most `min(4, half the gha pool limit, runners free now)` of them at once, and at
  least 1; the batch's request for runner units is for that many, never for all its shards, so
  it does not sit waiting for the whole set while task checks starve. The shards beyond the width
  start as the first ones finish and give their units back, in later waves of the same run
  (`RunSpec.width`, `execute_sharded`). The landing band's priority is unchanged.
- Not done: shards that do not fit do not move to a node with room; they wait for runners.
