# 1398: a short test-wait floor for known-red re-runs

Status: proposed; `crates/daemon/src/suites.rs` is protected, so it needs the owner's approval.

## Context

After a landing, `suites::ledger_run` re-runs the known-red tests of the landed fix task. Such a test that waits for something that never comes sat out the 900 s floor. On 2026-11-28 the 14-day report put six `recovery::*` tests at a 900 s median each in that re-run, about 47% of its test time, while tasks waited for test-suite slots.

## Decision

The `~ledger` run, and only it, gets `MASON_TEST_MIN_WAIT_S=120`, overridable by `MASON_LEDGER_MIN_WAIT_S` in the daemon's environment. Its wall time and floor are recorded and shown in `mason report`.

## Consequences

- A failing wait gives up after 120 s, or after what the test itself asks for if that is longer.
- A fixed test that needs longer on a slow machine reopens its entry and gets a follow-up task. The entry is lifted later by a base run's proof (`baselift`). This can cost a spurious follow-up; raising the setting is the remedy.
- The red comparison at the base inside the same run uses the same floor.
- Lowering `MIN_WAIT_SECS` was rejected: ordinary runs need it for slow step-host launches.
- A project registration key was rejected: one value for the machine is enough for now.
- A log line alone for the wall time was rejected: the report cannot read it.
