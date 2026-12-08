<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 1886: a split issue has an umbrella parent and children linked in their own table

**Decision.** Approving a split brief emits one event, `TaskSplit`, which files every child and ends
the parent `Canceled` with `split_into` set; no new state. The issue keeps `tracker_items.task` ->
parent and gains `tracker_item_tasks` rows for the children. The tracker treats an issue with such
rows as split: no canceled-link alert, no refile on relabel, closure cancels unlanded children,
edits become notes, and the issue closes only when every child is landed or canceled and one landed.
A failed child or an all-canceled split leaves it open and listed.

**Why the protected files.** `core/src/task.rs` holds the umbrella field; the event and its fold are
in the same trust boundary. Children are filed with the parent's trust and the owner's recorded
approval (`approved`, `explored`), never more. `prompts.rs` is unchanged: a child's brief is an
approved `ready` brief, so R4's section applies.

**Cost of changing it.** `tracker_item_tasks` is append-only and not rebuilt by replay; the mirror
state of a split row is a `;`-separated key list in `tracker_items.mirrored`.
