# 2286: deferred card answers

## Decision

A failed task's card takes a deferred owner answer (`--after <task>`), kept in its own table. It is applied through the ordinary owner answer when the blocker lands, and otherwise ends in an alert that leaves the card to the owner.

## Why

`wait_for` retries from the default step and cannot be reached from a card that has no such option. Reusing it would rerun the develop step that had failed, not carry out the option the owner chose.

## Choices

- The carry-out is not tried when deferring: an option refused today (for example the self-task cap before #2515) may be allowed at apply time. #2515 has landed, so the owner can now answer #2473's card directly and needs no `--after`.
- Only waiting rows hold the automatic retry. An ended wait leaves an alert and the card, which holds or not by its own rules.
- Ended waits do not fall back to a plain retry and do not call recovery.
- Triage and the clock are refused while a wait is pending, so they cannot answer the card the owner decided.

## Trust

Protected paths touched: `crates/store/src/migrations.rs`, `crates/store/migrations.lock` (one appended step and hash) and `crates/daemon/src/attention.rs` (two hooks: refuse triage/clock while a wait pends; clear the wait on an owner answer). No gate or test is weakened.

## Not verified

The integration tests call `pass_waits` directly; the real pass loop was not watched. Monitors are not changed; they can draw `waiting` from the card JSON.
