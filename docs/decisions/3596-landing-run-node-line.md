# 3596: a queued landing run waits in a node's line

## Decision

- A landing batch's suite run (id `b<N>-…`, not `b<N>-post…`) that no runner picked up within
  `queued_move_after` queues one request for a node's unit, at its first task's rank in the
  landing band. Outside-push re-checks, post-land, debt and ledger runs do not.
- The GitHub run stays queued. When the unit is granted the jobs are read again; a run no runner
  has started is cancelled and placed on the node, else the unit goes back.
- A node with a unit free is preferred to the full one waited for.
- Nothing running is preempted. `MAX_MOVES`, `prefer = "github"`, the stay rules and Xcode apply
  as before.

## Why

A try for a free unit loses every slot that frees to the requests already queued for it.
