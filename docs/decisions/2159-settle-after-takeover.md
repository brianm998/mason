<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2159: a settle time after a takeover

## Decision

Within `[auto] settle_s` (default 900) of the last takeover, the planner's zero-cost exceptions (the gap, "a takeover interrupts nothing", "a quiet machine") do not apply; the update waits for the gap. `scripts/exit/` is classed `none`.

## Why

Just after a takeover nothing has resumed, so cost reads 0 and four pairs of takeovers 2-3 min apart happened in 23 h, each re-queuing steps and checks.

## Runtime use of `scripts/`

Exit scripts run from the task's worktree, so they never reach the runtime. Other `scripts/` stay `low`; this was not audited file by file.

## Left open

Cost does not count recovered tasks in the store; a settle time replaces it.
