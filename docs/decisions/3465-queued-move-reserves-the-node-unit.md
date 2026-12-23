# 3465: a queued GitHub run moves to a node only on a unit it holds

Task #3739. Extends decision 2370, item 4.

## Problem

The move asked only whether a node had room. Nothing was held, so every waiting run got the same
yes, was cancelled, and then found the node full.

## Decision

1. The move takes one unit of the node from the broker (`take_node_unit`, no wait) before the
   GitHub run is cancelled. No unit: the run keeps its place in GitHub's queue, and the move is
   asked again 2 s later at the earliest.
2. With the unit held the run's jobs are read again. If a runner has one, the unit goes back and
   the run is left alone.
3. The unit goes to the caller that places the run (`NodeMove::take`). For a check, the step's
   home moves only when the run is cancelled.
4. The count behind `MAX_MOVES` is a file, `<data>/node-moves/<step>`, holding the run's tree key
   and the number. It replaces an in-memory list. It is kept beside no run record because a move
   deletes the run record. A new tree or command starts from 0.
5. A check moved to a node is handed back to be placed. `run_retrying_check` treated the move as
   a run with no result and pushed it to GitHub again.
6. The GitHub shards of a split check have no node move: they are on GitHub because the node had
   no room, the split already takes them back when it has, and a move there ended as "GitHub
   could not take the shards".

The broker's limits and `sched.rs` are unchanged.

## Not verified

- Not run against a real node or real GitHub.
- A runner can still take the job between the second read and the cancel.
- A moved test step takes the node unit for its first job; its further node shards take units
  as any node run does.
- Nothing removes old `node-moves` files (one small file per step and suite).
