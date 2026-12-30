<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# 4381: the git alert has its own limit, and the workflow check is keyed on commits

Amends decision 3096 for the alert only.

## The alert

- The owner is alerted above 200 git starts a minute (`ALERT_SPAWN_BUDGET`), the limit a busy
  daemon should stay under; the owner asked for one when filing task 4659. 30
  (`DEFAULT_SPAWN_BUDGET`) stays the idle figure `poll_budget` checks. The HTTP limit stays 20.
- No rate alert is looked for in the first 5 minutes after a start, when every cache is empty.
- While an alert stands, its text follows the latest rate and top call site.

## The workflow check

- "Does this worktree touch the workflows" is kept for as long as the base commit, the `HEAD`
  commit and the stamped files are the same. The commits are read from the ref files.
- When they cannot be read that way, or a git read failed, the answer lasts 30 seconds.
- Not stamped, so no longer re-checked after 30 seconds: ignore rules outside the worktree's
  root and `.github` ignore files and the repository's `info/exclude` (a global
  `core.excludesFile`). A change there is seen at the next commit, staging or workflow edit.
