# 1760: a timed-out needs_owner session holds its keys for 12 hours

Decision: unchanged findings are not re-asked for `needs_owner_repeat_h` (default 12) after a
`needs_owner` timeout. "Unchanged" compares severity, summary and evidence with digits folded,
because ages in summaries grow every check. Cost: a real change that only alters numbers is
not seen until the horizon ends. No gate, budget or verdict logic changed.
