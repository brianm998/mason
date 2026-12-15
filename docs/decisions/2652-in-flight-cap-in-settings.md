# 2652: the in-flight cap is set in Settings, beside the count it applies to

Decision: the settings answer carries `in_flight` computed by the daemon's own `takes_slot` and `in_flight_hold`, and the monitor shows that count next to the cap instead of counting tasks itself.

Why: the stage tiles count every active task across projects, while the cap counts one project's tasks minus those landing or waiting for the owner, so the two never matched. One counting rule, in the daemon, keeps them the same.

`held` is every queued task while the project is at the cap, and 0 otherwise: the same test the admission hold uses, without the check and file holds `cap_alerts` adds.

`clients/features.toml` is a protected file; this adds one feature row.
