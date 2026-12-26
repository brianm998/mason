<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 3688: `--exact` only when every filter is a full test path

**Decision.** A `run_check tests` call keeps `--exact` from a suite's `rerun` only when every
filter equals a test's full name as read from the worktree. Otherwise the flag is removed. A
filter that is part of no full name is also passed as the full names it loosely matches (at most
100), beside the filter itself.

**Why.** The names read from source are a best guess (`#[path]` and macros are not followed), so
they cannot safely replace what the agent wrote under `--exact`. Running a few tests more costs
less than a build that runs none.

**Trade-off.** One partial filter removes `--exact` for the whole call, so a full path beside it
also matches by substring.
