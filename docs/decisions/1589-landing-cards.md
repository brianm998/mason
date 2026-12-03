<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 1589: Landing cards use the daemon's per-project view, split drawn from existing fields

**Decision.** The Swift Landing page draws one card per project from `LandingView.cards`, with
ordering, Waiting set and width rules in `MonitorCore` so they are unit-tested without views.
The split batch is drawn as indented branches (landed, parked, still verifying) derived from
`BatchLine.landed/parked/tasks/split_round`.

**Why.** The daemon already sends everything per project (#1568). It sends no tree of halves, and
inventing a protocol field here was outside this ticket; the branches show every fact the
daemon gives. Detail pages are another ticket, so their routes are stubs.

**Consequences.** If the daemon later sends halves, `splitBranches` is the one place to change.
Widths are stored under `landingCard.width:<project>` (the Waiting card under "waiting card").
