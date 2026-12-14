<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2389: Snapshot the world by sequence and reducer hash; refresh only affected tasks

Status: accepted (task 2402).

## Context

Every start, rebuild and self-test replays the whole event log through the reducer, and every
reduced event walked every task in `World::refresh`. The cost is events times tasks and both
only grow.

## Decision

- `refresh` recomputes the event's touched tasks, the tasks blocked by them (reverse index) and
  queued tasks whose `not_before` has passed (index by time). The indexes may hold stale
  entries but never miss a live one; they are outside `World`'s equality and rebuilt by
  `World::reindex` after a snapshot loads. A debug assertion compares with the full walk.
- A snapshot is a cache keyed by `(seq, reducer_hash)` in its own table. The hash comes from a
  build script over the engine and core sources and the codec, so no constant has to be edited
  and no build can read another's snapshot. A bad one is ignored, never an error; `verify` is
  where a bad one is reported. A full replay stays the fallback and the proof.
- The codec is hand-written in the store crate (core has no serde; engine stays free of I/O),
  with exhaustive destructuring so new fields cannot be forgotten.
- Snapshots are written on the writer thread after the append commits, so a failed snapshot
  cannot affect an append and a later change to `append_one`'s failure path does not race it.

## Consequences

The schema version goes up by one (the new table), so an older build refuses the database as it
does any newer schema; P10's rollback restores the backup. Every edit to the engine or core
sources invalidates snapshots (one full replay at the next start). Not measured: the start-up
time before and after (see `docs/stages/s2614.md`).
