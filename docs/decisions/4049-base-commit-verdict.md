# 4049: one verdict per base commit

Date: 2026-12-27. Status: accepted (owner's plan of 2026-12-27 to keep develop green). Task #4318.

## Decision

A base commit of a project that lands through MASON is **green**, **red** (with the failing
names) or **untested**. It is green when every product compiles, lint passes and every blocking
test passes.

- **Blocking**: tests whose group is not `on_red = "warn"`, and the exit scripts picked for the
  changes since the last green commit. No other exit script turns the base red; its failure still
  gets a ledger entry and a fix task from the rolling full test.
- **Red** needs one confirming rerun. A job no runner took, a run cut off at its time limit and a
  failure that names nothing give **untested**. A build or lint suite names no test, so its
  failure is red.
- A blocking test on the known-red ledger keeps the verdict red, with its fix task: an excuse for
  a task is not a green base. Quarantined (flaky) tests do not.
- A check follows the tip, one per project. A moved base is checked after the running check ends;
  the commits between are skipped. An untested commit is tried again after 30 minutes, four times
  in all.
- Readers: the project card, the red pause (no pause while the tip is green), the post-land
  admission hold (a green tip lifts it) and the update channel. A red full run keeps its own row
  and no longer makes the card red once a verdict exists. For updates, a red of only known-red
  tests counts as before.

## Why

The card, the post-land hold, the ledger, the red pause and the update channel each had their own
idea of whether develop was green, and no check followed the tip.
