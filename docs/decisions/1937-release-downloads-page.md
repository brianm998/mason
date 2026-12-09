# 1937: the Downloads page

Decision: the per-project Downloads page is built in the Swift and Compose monitors with no daemon change, on D4's DOWNLOADS view and D5's card.

- Shared vectors: both clients implement the same pure rules and test them against one hand-written file, `schemas/golden/downloads/page-rules.json`, so a rule that drifts in one client fails there.
- Train headings only for train-class releases: a project with no train gets a single list with no heading; with trains, versioned and other releases sit under "Versions" and "Other releases".
- Nothing before tracking is drawn: a bucket that starts before `tracking_since` is dropped, and the figure for earlier downloads is the one "before tracking began" note.
- Phones show the chart and a three-column table without row expansion; Android only gets exhaustive branches and stays todo.
- The width and the other-releases switch live in the model and are sent in `Subscribe`; a view for another pair is dropped.

Trust: changes `clients/features.toml` (a trust file) to mark `release-downloads-page` done in swift, compose and ios; this needs the owner's approval. Not verified: no build or test ran here.
