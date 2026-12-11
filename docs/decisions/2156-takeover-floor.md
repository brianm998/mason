# 2156: a floor between takeovers

Decision: every automatic self-update waits at least `takeover_floor_s` (default 15 min) after
the last takeover, urgent and idle ones included, unless the last takeover failed or was rolled
back. Urgent updates use `[auto] urgent_min_gap_s` when set. Rollbacks bypass the gap code.
Why: two takeovers 2-3 minutes apart re-dispatched checks twice for no gain (#2360).
Trade-off: an urgent fix can wait up to 15 minutes after a takeover; set `takeover_floor_s = 0`
to turn it off.
