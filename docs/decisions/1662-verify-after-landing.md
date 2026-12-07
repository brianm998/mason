# 1662: Landing: verify after the push for a task tested on the current base

Status: proposed (design record, task 1673; waits for the owner's approval, as it changes when a gate runs).

## Decision

`landing.toml` gets `verify = "before" | "after"` (default `before`, today's behaviour). Under `after`, a task whose head sits on the base's tip (or whose base moved only in files it does not change) lands alone with lint and a build; the other tiers run on the new tip. A red post-land run holds admission of new non-urgent tasks, runs rerun then bisect over the folded landings, and files one urgent fix/revert task. A green post-land run, or a fully verified batch landing, lifts the hold.

## Why

Landing took p50 33 min per task, and every batch repeated tiers the task's test step had run on the same base. 

## Consequences

- A bad merge can reach develop for the length of a post-land run; the hold, the ladder and the fix/revert task bound the damage. No automatic revert.
- Start with mason only and compare red-develop hours and land time for a week.
- Hold state is in memory (lost at restart).
