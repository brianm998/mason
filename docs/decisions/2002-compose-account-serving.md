# 2002: The Compose client shows each account's tasks and each task's account

Status: accepted (task 2181).

## Context

Decision 1995 added `ProviderStatus.serving` and `TaskRow.account`. The Compose monitors did not
read them, so the owner could not see which account a task ran on.

## Decision

- The rules live in core (`ProviderServing`) so they are tested without a view.
- A card's list keeps the daemon's order (running, then waiting; oldest first). A running line
  reads `#id title · project · step · model · age`; a waiting one `#id title · project · waiting
  for a session · age`, drawn faded. Empty parts are left out. A card serving nothing adds nothing.
- The account count is the number of distinct provider names in the usage view (always
  subscribed). A task row names its account only when that count is above one and the row has an
  account; with a single account the label would say nothing.
- The task page's "Account: name" line shows whenever the row has an account, whatever the count.
- The conformance item for a row is not changed: it is compared with `crates/conformance` and the
  Swift client; adding the account there belongs with both twins.

## Not verified

Nothing was looked at on a screen. See stage note s2227.
