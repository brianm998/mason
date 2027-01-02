<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 4780: short work runs while a whole-machine request waits

## Decision

- While an exclusive request waits, work of any project starts when it is expected to end before
  the machine has drained for that request, whether or not the request names its resource.
- A time is taken from the caller's estimate, else the longest of the last 5 measured holds of the
  same needs, else 10 minutes. Holders are treated the same way. A time that is not the caller's
  estimate must end strictly before the drain.
- What a request sets aside does not hold such work back when that request cannot itself start
  before the drain: the exclusive one, and those waiting behind it.
- A running exclusive request is unchanged: only the landing build of decision 4755 runs beside
  it. That build may now take a `compile` slot above the limit when the run holds every one.

## Why

One interactive `mason run --exclusive` kept other projects waiting for up to 31 hours (task
#5045). A holder with no estimate made the drain unknown, and work with no estimate never passed.

## Trade-off

An assumed time can be wrong. Work that runs longer than assumed delays the exclusive request,
and a holder that overruns moves the drain out, so more short work may start (as s552 already
allowed for estimated work). Measured times are kept per set of needs, not per command, and are
lost when the daemon restarts.

A converted request's `compile` drain (#4973, s681) keeps its own rule: only work and holders with
an estimate count.
