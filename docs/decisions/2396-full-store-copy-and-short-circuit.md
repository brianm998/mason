<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2396: A full store reduces into a copy and refuses appends at once

Status: accepted.

Before, `append_one` reduced the event into the writer's world in place and then wrote it. When
the write failed (a full disk), the world was rebuilt by replaying the whole log on the writer
thread, with an `expect` that would end the process, and the next append did the same.

Now:

- `append_one` reduces into a copy of the world and swaps it in only after the commit. A failed
  or refused append leaves the live world untouched, so no replay is ever needed and the `expect`
  is gone. **Chosen: always copy.** The in-place reduce cannot be undone, so a copy only "when
  the store is full" would still need a replay for the first failure. The copy cost per append
  was not measured against the live store (about 51,000 events) in this change; the writer is
  no longer able to avoid it. If it shows in profiles, the fix is cheaper-to-clone world parts,
  not a return to in-place.
- A write that fails with `SQLITE_FULL` (matched by error code) sets `full_since` in state shared
  with `Store::append`. While set, `append` returns `StoreError::Full` without queueing; one probe
  per `FULL_PROBE_INTERVAL_MS` (30 s) goes through. A success clears the state. `append_at`
  takes the clock, so tests inject time.
- The daemon's `store_full` flag is gone; `store_full_since()` reads the store. `is_disk_full`
  also accepts `StoreError::Full`.
- `Store::replay_count()` counts replays (open, rebuild) for tests; `Store::cap_pages` sets
  `max_page_count` on the writer's connection to simulate a full disk.
- `tests/no_copy.rs` now asserts one copy per append instead of none: that assertion described the
  in-place design this record replaces.

Not verified: behaviour on a really full volume (only the page cap was exercised), and the copy
cost on the live store.
