# 1721: A proven update is not replaced by a newer commit

On 2026-12-06 three built and self-tested targets were dropped in an hour for newer ones, and
no update took over.

**Decision.** Of the two options (keep draining the current target, or switch only to a newer
target that is already built and proven), the first. While a planned update drains, a newer
target is filed as the next `Pending` and runs (build, drain) after the takeover. The drain
deadline is set once, when the proven build starts to drain, and never restarts. The
`update_replace` flag is gone; the drain no longer ends early for it.

Why not the second: a runtime already `READY` for the newer target is rare, and switching
would restart the wait.

**Visible.** `mason update status` says "taking over X when the drain ends at HH:MM; Y follows"
and counts newer targets filed while an update ran. A warning is logged when one arrives
during a drain.

**Trust.** `update.rs` is protected: its drain no longer returns on the replace flag, and
`drain_cap` is split out. Needed because three proven builds were thrown away in an hour and no
update landed. Rollback and no-downgrade rules are unchanged.

**Not verified.** No daemon integration test with a fake channel was written (the planner
needs the real mirror); unit tests cover the status text and merge only. The deadline counts from
the start of the drain, not from `Pending.since_ms`, which can lie hours back in an off-peak wait.
The monitor banner shows the plan lines from `status_lines`; I did not check its rendering.
