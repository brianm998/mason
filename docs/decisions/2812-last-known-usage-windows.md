# 2812: provider cards keep the last known usage windows

A window the latest snapshot lacks (a failed Codex turn has no `rate_limits`) is drawn on the
card from the newest `usage_readings` row for that account and window, marked `last_known`.
It is display only: `usage_latest`, holds, pacing and routing still read the snapshot the
provider really reported. A blocked snapshot makes the remembered window "blocked"; once its
reset time has passed it shows "reset at HH:MM, no new reading yet" with no percent and state
ok. A new reading in the snapshot replaces it. Readings are looked up over the last week.
