<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# 4380: a batch runs the regression set once

Amends decision 3472.

## Decision

The `cargo-workspace` run of a batch round leaves out, by full test name, what the `regression`
suite passed in that round on the same tree (`HEAD^{tree}`).

- Only a green run of the `regression` suite counts. A red or cut one leaves nothing out, so its
  passes run again too.
- A name is left out only when exactly one test of the tree holds it.
- Known reds, tests a member was filed to fix and tests seen red in the batch still run.
- Nothing is left out in a forced whole run, in a search for the culprit, or when a member has
  `--testing-override full`. A batch at a filed level `full` without the override does leave
  them out: each still runs once on its tree.
- A member's test-step pass of a regression test changes nothing, as before.

## Debts

The `cargo-workspace` run that leaves these out can still settle a `tests:all` debt where it could
before. Every test left out passed on the very tree that run judges, in the same round, so the two
runs together cover what the one did. The note therefore does not carry the words that
disqualify a run (`MEMBER_PASSED`, "picked tests left out"). The `regression` suite alone still
settles nothing.

## Not covered

A batch at testing level `smoke` runs the smoke set in `cargo-workspace` without this rule.
