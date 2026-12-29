# 4205: revert a break of the base first and fix it afterwards

Task #4321, owner approval 2026-12-27. Extends decision 2880.

## Decision

The rules are in `docs/landing-steps.md`, "Reverting a break". The choices someone may look up:

- Of a batch, only the member that turned the names red is reverted; all of them when the members
  cannot be told apart.
- A red parent is followed back at most 3 landings.
- A direct push is reverted 30 minutes after the red is confirmed, unless a fix task of it has
  landed or is landing. MASON may take a person's push off the base: one alert names the commits
  and the revert, `revert_log` records it, and history keeps the commits.
- Never by itself: store migrations (they only go forward), a revert, a fix, or a revert that
  does not apply. A direct commit counts as a fix when its subject starts with `Fix` or `fix:`,
  because it has no task to ask.
- A red lint on the revert is run once more. Batch #2409's revert was refused because its lint
  was killed (signal 15) while compiling, not because a generated file was stale.
- These reverts are written to `revert_log`, so they count toward the CI revert's daily cap.

## Why

`post_land_revert` had been on and had reverted nothing: batches often hold several tasks, and
direct pushes were never looked at. Each break then stayed on develop until a fix was written.
