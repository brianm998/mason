# 3633: Land now on a whole red batch

Status: proposed (task #3577, waits for the owner).

## Context

The owner's Land now on a batch that was already red only marked its members; the search for the
cause went on. The owner had to abandon the batch and mark each task alone.

## Decision

- A mark on every member stops the search (`rerun`, blame, bisect, fix-forward) and lands the
  tree the current round assembled, with the reds it has. A moved base is merged and checked as at
  any promotion; a conflict sends the member back.
- It passes no more than Land now passes elsewhere. A red build floor, a red lint suite, a red
  regression set (without `--skip-own-tests-and-regression`) or a pr mode's checks keep the
  search going, and the reply says so. A red own test still sends its task back first.
- The base's red alert and freeze are not cleared by such a landing: it shows nothing about them.
- The debt is recorded at the press, one per member, for the landing tier, so the reply can name
  it; the suites it covers are not recorded a second time when the batch lands.

## Consequences

A landing this way can leave the base red. The debts run after the merge and name it. One debt per
member owes the whole tier, including suites that had already finished green.
