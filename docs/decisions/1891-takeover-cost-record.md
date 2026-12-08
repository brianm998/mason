# 1891: one store row per takeover, counted by hooks outside the takeover's logic

Nothing kept what a masond takeover cost the work in flight, and the fixes filed beside #2088
need a measure. Each takeover is now one row of the `takeovers` table (an appended migration)
with a JSON body that `crates/daemon/src/takeover_cost.rs` reads and writes whole.

- **Old daemon.** `drain_within` calls the module at its start, once per wait line and at each of
  its three returns; the two door sites (`jobs.rs`, `suites.rs`) wrap `Live::hold_new_timed`
  with `door_enter` / `door_leave`. `take_over` writes the row just before the exec. A check
  still at its door at the exec is recorded as held for the time it had waited, because the
  exec ends it before it is let in.
- **New daemon.** `health::on_start` marks the row served when the previous health row was
  `planned`, and adds a `crash` row (no drain) when it was not. For 15 minutes after that each
  hook adds to the latest row. A second takeover inside the window ends the first one's.
- **Why `update.rs` is touched.** It is in `PROTECTED`, and the drain's numbers can only be seen
  there. The change in it is calls into the new module (`set_kind`, `drain_*`, `exec`, `abort`)
  and one sentence added to `info()` for the monitor; no decision of the takeover changed.
- **Agent tool errors.** The controller cannot count a refused connect, so `mason-mcp` counts
  calls it answered `pipeline controller unavailable` and sends the count and the wait with its
  next call that connects (`"unavailable"` in the request); the agent step's contract hands it to
  the module. Only agent steps (`jobs.rs`) wire it; the other contracts (critic, diagnosis) do not.
- **Monitor.** The panel's text is the protobuf `UpdateInfo.daemon_text`, shown by both the Swift
  and the Compose client, so the last takeover's totals are appended to it by the daemon. No
  client code or protobuf field changed.
