# 1947: download counts on the release page

Decision: the release page shows the build's downloads from `ReleaseView.downloads`, with no daemon change.

- Visibility decides what shows: draft is "Not public yet" with no counts (only the owner's own fetches count); public shows counts; superseded and discarded show them greyed; failed and unknown show no block.
- The chart reuses D6's `DownloadsChart`. A build has no platform split per period, so a bar with no split fills whole in the accent colour; D6 bars always have a split and draw as before.
- The page links to the project's Downloads page; the other-releases toggle does not apply to a build.
- The pure rules are mirrored in both clients and tested against D4's `build-assets` golden; no new golden, because goldens are hand-reviewed.

Trust: `clients/features.toml` (a trust file) marks `release-downloads-build` done in swift, compose and ios; this needs the owner's approval. Not verified: no build or test ran here.
