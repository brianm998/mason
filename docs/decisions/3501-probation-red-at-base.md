# 3501: A probation test that reproduces at a base is red at the base

Status: proposed (task #3571, needs the owner's approval: landing verdict logic). Extends 0248.

## Problem
A flaky-test fix (#3514) landed untested and made its test fail every time. The quarantine went on
probation, and since only a flake (a red that passes a rerun) counted against probation, nothing
treated the failure as the fix's regression. Batches spent hours hunting for it.

## Decision
- A quarantined test on probation that fails, fails the rerun, and fails alone at a base containing
  the fix task's merge is red at the base. It is recorded as source `base` under `<suite>~ledger`,
  because the quarantine row holds the suite's own name.
- One urgent task names the fix and its merge. The quarantine points at it, without a probation
  mark, so passes count from 0 once it lands.
- The base run is required, not the rerun alone: a rerun on a batch's tree cannot tell a fix that
  broke the test from a member that did, and would file a task blaming the wrong change.
- A task filed to fix a test is excused for it by neither the quarantine nor the ledger in a run
  over a tree holding its branch: its own step, its batch and the batch's probes. A run of the base
  alone still excuses it, so a failed fix is not read as a red base.

## Consequences
One extra run of the failing probation tests at the base, once per regression. A fix task whose test
still fails on every run is now sent back where it used to land.
