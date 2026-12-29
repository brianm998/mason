# 2880: a post-land culprit is reverted automatically when the evidence is strong

Status: proposed (needs the owner's approval: it moves the base by itself).

## Decision

`[on_red] post_land_revert = true` in `landing.toml` (default false). With `verify = "after"`, when
the post-land bisect pins exactly one landing (one task), the red reproduces on that landing's
commit in one more run (after the existing rerun), and the landing's parent is green, landing makes
a `git revert` of it on the base, runs it through the lint tier and the build floor, pushes it as a
batch of one ("revert of #N: <tests> red after landing"), sends the task back to development with
the failing log, lifts the post-land hold and cancels the "Fix or revert" task if one was filed.
Every other case files "Fix or revert" as before. A fix task for a known red, and a revert, are
never reverted.

Which landing is reverted, batches of several tasks, direct pushes and what is never reverted
were changed by decision 4205.

## Why

Pipelines that test after landing back the culprit out (Mozilla sheriffs, Google's automatic
rollback, Chromium's bisection service). Without it develop stays red and landing stays held until
a task has gone through the whole pipeline.

## Not changed

Mason's own `.mason/landing.toml` is unchanged: the key is set there only when the owner says so.
