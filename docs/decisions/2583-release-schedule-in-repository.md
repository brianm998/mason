# 2583: the repository declares the release schedule

Decision: `[train.schedule]` in `.mason/release.toml` is the default for when a train builds by itself; the machine-local registration may replace it per train or switch it off.

Choices:
- **Registration wins, entirely.** A `kind = "release"` table for the train (its `train`, or no `train` on a one-train project) replaces the repository's schedule, not key by key. `enabled = false` turns the train off with no trigger keys.
- **Inert until the first ready build.** A repository schedule does nothing until the train has a build that ended `ready`, so landing a release.toml never starts an unattended first build. Dry runs record nothing, so every record counts. A registration schedule keeps its old behaviour.
- **`every_days` (1 to 14).** The nightly build at `at` waits until the newest build (any trigger, any outcome) is at least `every_days` days old, less the 6 h catch-up window. Counting elapsed time rather than calendar days keeps "30 h is too early, 47 h is due" true whatever the hour. It applies to `at` only; `when_drained` keeps `min_gap`.
- **Pure decision.** `release_auto::decide` takes the resolved settings and `has_ready`; the daemon (`release_schedule::all_specs`) resolves registration over repository per train.
- **Outlook names its source** ("from .mason/release.toml" or "from the registration") on the nightly line, plus the date when `every_days` > 1.

Not verified: see `docs/stages/s2827.md`.
