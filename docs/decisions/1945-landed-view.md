# 1945: The LANDED view takes its release groups from the accounting snapshot

Decision: `ViewKind LANDED = 14` / `LandedView` lists, per project, the landed tasks grouped by the release tag that first holds their merge. The membership (`ProjectSnap::task_release`, `releases`) is computed with the release accounting on its pool thread, from `git log --first-parent --format=%s <prev>..<tag>` per release tag, oldest first; the view only reads the snapshot and never runs git.

Release tags are the project's non-discarded, non-failed build records whose tag exists locally, in record order. A task whose merge no tag holds is in "Not released yet". Until the snapshot is ready (or when it holds an error, or the project has no tags) the column is one group with an empty `release`. Each column keeps the newest 200 cards (by the time the task entered Landed); `hidden` counts the rest. The landing batch comes from the store's batch rows (`landed` list); 0 if none.

Trust: no protected path is touched.
