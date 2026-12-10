# 2001: The Swift monitor shows which account serves which task

Status: accepted (task 2180).

## Context

Decision 1995 (task 2179) added `ProviderStatus.serving` and `TaskRow.account`. The Swift monitor
did not read them, so the owner could not see where work was going with two or more accounts.

## Decision

- A card lists its serving tasks under the sessions line, outside the "Usage details" disclosure,
  one task link each; tasks waiting at the gate are dimmed and say so.
- A task row names its account only when the daemon knows two or more accounts; with one, rows
  are unchanged. The count is kept in its own model property (`accountCount`) so rows do not
  redraw on every usage update.
- The task page shows "Account: <name>" whenever the row has one, before any tokens are reported.
- "Doing:" keeps its label: decision 1995 kept its meaning.

## Not verified

No on-screen check; offscreen renders and unit tests only.
