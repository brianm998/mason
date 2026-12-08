# 1784: The updater waits for live batches only; a promoting batch gets a grace; a bisect's answer is settled before a yield

Status: accepted (stage 1794).

On 2026-12-07 the update status named a batch of a paused project that nothing ran, a takeover abandoned a batch that had been `promoting` for 57 minutes, and a batch that had just bisected a red task yielded without parking it or landing the clean tasks.

## Decision

- Abandoning a dead daemon's batches is done once at start for all projects, not by a coordinator that a paused project never starts.
- What the update wait lists is what it waits for: unfinished rows in projects `busy_projects` reports.
- Past its deadline a takeover lets `promoting` batches finish for `takeover_promote_grace_s` (default 600, update.toml, a setting not a gate), then abandons them. Update now does not wait.
- A split that reached its answer is settled (blamed tasks parked) before the batch yields. A remainder the split's own runs proved green lands first; `land_early` no longer refuses under a yield. A split cut short by the yield still yields with its results kept.

## Not decided

Landing under a yield uses the same early-landing checks as without one; nothing in `PROTECTED` changed.
