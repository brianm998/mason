# 2726: read a codex limit's reset from its message

Decision: parse `try again at <when>` in the adapter and set `Blocked.until`; never guess, so an
unreadable or implausible time (past, over 35 days) stays unknown. The host offset comes from
`/bin/date +%z` inside the adapter, avoiding a new dependency or a cross-crate move.
