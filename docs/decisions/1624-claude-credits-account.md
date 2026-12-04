# 1624: Claude API credits as a credits account

Status: accepted (task 1640).

Decision: the monthly API credits of Claude Max, Ultra and Team plans are a `billing = "credits"`
account that uses the Console organization's API key only. Spend is counted from each session's
reported cost since the latest `cycle_day` (UTC, 1-28), not the calendar month, and the limit is a
prepaid amount: reaching it, or the "credit balance is too low" error, holds the account until the
next cycle day (`kind = "credits"`, a timed hold the gate releases by itself).

Why a new outcome and hold reason: the message is neither a crash (it would fail the task) nor a
usage limit (no reset text; the reset is a billing date we compute).

Why the key and never the OAuth token for this account: with the token the CLI draws on the plan's
limits, and the credits would expire unused.

Why `cycle_day` stays 1-28: every month has the day, so no month-end rule is needed.

Not decided here: the proxy's preference for credits that expire soonest.
