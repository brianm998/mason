<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 1880: the release build page draws what the view carries

No proto or daemon change. The page uses `ReleaseView` (#1690), the owner commands of #1698/#1697
and the raw route of #1696, and says "not in the view yet" where the view has no data.

Gaps for the owner to approve and file (each needs a daemon or proto change):
- `draft_url` is always empty (`view.rs`), so the draft's link never shows yet.
- `typical_ms` is always 0, so steps show no "of typical".
- `ReleaseRunView` has no jobs, current step or job links; the page says so.
- `ReleaseArtifactView` has name and location, no size.
- `ReleaseRef` (history builds) has no visibility, so superseded drafts are not greyed; only the
  public build is marked. A `visibility` field on `ReleaseRef` would fix it.
- `TrainReleases` has no id of the running build, so the Releases card links only the last public
  build.
- The cleanup has no protocol command, only the HTTP route, reached as a raw command.

Decisions:
- Re-run failed jobs is the retry command (after an upload the tag and draft stay); it and Clear
  failed are offered only while the draft is kept.
- The failure text is the daemon's `next_action`, not client wording.
- No Publish control: publishing is the owner's step on GitHub.
- `clients/features.toml` is not changed (protected); the owner may add a feature entry.
