# 1375: land the half of a split that passed while the search goes on

Status: accepted (owner asked for it on 2026-11-28; landing.rs and crates/landing are protected).

## Context
A red batch held every member until the search for the culprit ended and the survivors were verified again, even when one half had already passed the full checks (batch #966).

## Decision
When a split has one red half and one green half, and the green half's run was the same verification a batch of exactly those tasks gets, the green half is promoted at once. What lands is the verified commit: the integration worktree is put on it and `finish_with` folds and re-verifies it if the base has moved, as for any batch. If that fails or any condition is not met, nothing lands early and the tasks stay for the ordinary landing.

**The search against a moved base:** it does not finish against the old base. Each subset is assembled on the base as fetched, so every run after an early landing is on the new base; results kept under the old base tip are not reused (the key holds the tip). A red half found before the landing is searched further on the new base. A single task found red alone on the old base keeps that verdict (it was red against the base the search started from). A group blamed *together* would mix the old base's red with the new base's greens, so after an early landing it is run again on the new base and blamed only if still red there; otherwise nobody in it is blamed. And the survivors are verified whole on the new base in the next round before they land, so a clash with what just landed is caught.

## Consequences
- No gate is weaker: the same `verify`, the same promotion; only the timing differs, and the red half's tasks are not landed.
- Pull-request mode never lands early (not attempted).
- A task judged red alone on the old base and not run again is sent back as before; a clash fixed by the landing is possible but rare.
- Auto-revert (1401) does not cover a batch that pushed more than once: it records no base for it. Reverting only the last push would send back tasks whose code stayed on the base.
- An unfinished batch that landed part of itself holds the revert of an older batch.
