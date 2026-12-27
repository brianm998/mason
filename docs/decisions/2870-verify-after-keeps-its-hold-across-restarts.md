# 2870: verify = "after" keeps its hold and owed runs in the store

Status: accepted (owner request, 2026-12-16).

## Decision

MASON lands tested tasks one at a time (`verify = "after"`). The post-land hold and the landings
still owed a post-land run are kept in the store (`postland_holds`, `postland_pending`), so a restart
neither drops the hold nor loses the run. A post-land red is recorded in the known-red ledger for the
failed tests at that tip, so later batches and checks see it as red on the base.

## Why

A restart used to forget the hold, so tasks were admitted onto a base known to be red, and a landing
whose post-land run was cut was never checked. Landing a combined batch cost about 16 min of cargo
plus about 25 min of exit scripts and split every red.

## Consequences

A landing is run again after a restart that cut its run (a green rerun lifts the hold; a red one
holds again, reusing the open fix task). Tasks that do not qualify still go through the batch path
at `max_size = 4`.

## Amended 2026-12-25 (task 3993, approved by the owner)

Was: "A run that gave no result is not kept." On 2026-12-25 the suites of batches #2265 and #2266
were never run after their landing for that reason.

Now: the landings of a run that gave no result stay owed one. The run is made again with the next
post-land run or at the next daemon start, up to three more times. After that the loss is noted on
the batch and the suites the run picks are owed as debts by the landed tasks. A run cut by the
daemon's own shutdown is not counted. When a run had both a range part and owed exit scripts, the
range part alone decides: unrun scripts stay listed as owed anyway.
