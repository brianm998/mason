# 1554: the daemon says whether an update matters

Decision: the daemon always reads the pending range and sends `advice` (none, wait, soon, now), a headline, the full why and the next regular cycle in `UpdateInfo`. Clients draw it and never compute it.

Why: "N commits behind" does not say whether to update now. Reading a range changes nothing, so it does not need `[auto]`; only taking over does. `[auto]` stays off until the owner turns it on (decision 0013). The monitors say when there is no regular cycle and how to enable one.
