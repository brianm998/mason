# 3315: release state not yet read is not "no release.toml"

Decision: the daemon sends `SETUP_UNSPECIFIED` and `known = false` until a project has a release
snapshot; clients show "Loading…" and offer no setup. An older daemon never sets `known`, so a
new client shows "Loading…" against it; the two ship together.
