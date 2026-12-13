# 2336: the Compose monitor follows the Swift standing-approval design

Status: accepted (task 2498).

The Compose monitor reads standing approvals from `GET /self` every 15 s and on opening Settings,
and sends `POST`/`DELETE /projects/{p}/standing-approval` as raw commands, exactly as the Swift
monitor does (decision 2306). The texts, durations (default 4 hours) and test tags are the same so
the two clients stay interchangeable. Coverability is read from the hold's lines
(`StandingRules`); the daemon stays the authority. Replace the polling with a view field when one exists.
