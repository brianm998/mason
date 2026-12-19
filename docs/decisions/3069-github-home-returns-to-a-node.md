# 3069: a GitHub check home moves to a node with room after home_wait

Decision: a task whose check home is GitHub moves its home to a node that has room once its request for a runner has had no unit for longer than `[nodes] home_wait`.

Status: accepted (task #3267). Extends 3155's home rule.

## Problem

A home moved from a full node to GitHub after `home_wait`, never back. Checks on a full GitHub account waited up to 192 min while marmot had free slots.

## Decision

`step_home::View` gains `github_queued`: MASON's runner queue holds a request of this task with no unit. `decide` tracks `full_since` for a GitHub home as for a node home; past `home_wait` it moves the home to `best_node(f.nodes)` and records "GitHub had no runner for N s; node X has room" in `switches`. No node with room, `prefer = "github"`, or no waiting request (a runner granted or the run dispatched) keeps the home on GitHub and clears the clock: a started run is never cancelled.

## Not verified

Only the pure rule and one placement test with a fake GitHub were run. The waiting request itself is still moved by `gha_hop::sweep`; this rule moves the home for the next placement.
