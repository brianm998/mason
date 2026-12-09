# 1931: build tags in the update channel

Decision: a release tag is `vX.Y.Z-B`. A digits-only suffix is a build, never a pre-release
(as crates/releases/src/tags.rs). `lookup` with a wanted version lists `/releases?per_page=100`
and takes the published match with the highest build; legacy `vX.Y.Z` is lowest. `latest`
is unchanged and already excludes drafts; `Release::parse` also refuses `"draft": true`.

Consequences: only the first 100 releases are searched. Hand-written fixture, not recorded.
update.rs needed no change.
