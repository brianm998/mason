# 2370: Count node room from what the node runs; move queued GitHub runs to a node

Status: accepted (owner approval needed: sched.rs, remote.rs, place.rs, nodes.rs are protected).

On 2026-12-11 `mason resources` showed `node:... pool 6/6 in use` while the node ran two jobs,
and work waited for GitHub runners while the node had room. The broker's count of a node's
units was wrong both ways (check shards give their unit back while they run; a test step could
keep a node unit while its suite ran on GitHub).

## Decision

1. **Room is the smaller of two counts.** A node's free units are the broker's limit less
   what the broker holds, and never more than the node's `jobs.max` less its reported
   `jobs.running` (`nodes::reconciled_free`). The broker's limit already includes the node's
   free count when polled, so this is the same as "limit less the larger of held and running".
2. **Units no job holds are released.** The node reports how many jobs run, not whose. When the
   broker holds more units for a node than it runs jobs, for longer than `[nodes]
   stale_hold_grace` (default 180 s), the surplus is released: holders whose task has a run on
   GitHub first, then the longest-held. Each release is logged with holder and reason and
   shown by `mason resources` under the node's row with both counts.
3. **A step whose suite runs on GitHub holds no node unit.** `run_hosted_resuming` gives back
   the node units of the step's lease before the GitHub run starts or a recovered run is
   attached (`Giver::give_back_node_units`).
4. **A queued-only GitHub run may move.** This changes #1956's rule ("a run already handed to
   GitHub is never cancelled"). A run no runner has picked up (`picked_ms` empty) for
   `[nodes] queued_move_after` (default 120 s, 0 = off) is cancelled when a node has room for its
   suite; it did no work. The step then takes the existing path of a run GitHub gave back
   (`run_hosted_resuming` places it on the best node). A run a runner has started is never
   moved.

## Not done / not verified

- The node's status carries no per-job list, so a surplus cannot be tied to one holder; the
  holder choice is a heuristic (task with a GitHub run, then oldest). A step still preparing
  its job for longer than the grace could lose its unit; its request is then re-asked by the
  existing paths.
- A moved run is placed by the step's normal node placement; it is not re-inserted at its old
  GitHub-line arrival time, so "keeping its rank" holds only as far as that placement ranks it.
- Not run against a real node or real GitHub; the exit script uses a seeded node and a fake
  GitHub with an injected clock.
- The 2026-12-11 path that left node units with GitHub-run steps is not reproduced; the fix is
  at the point every GitHub run passes (the executor arm), not at one traced cause.
- The "started run is never moved" unit test only shows a run picked up inside the bound is
  untouched; that the move is looked at only while `picked_ms` is empty is by construction.
