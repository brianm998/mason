# 2821: the trust reviewer judges fix-forward repairs, conflict resolutions and submissions

Status: accepted by the owner's request of 2026-12-15 (#2940); trust files change (selfguard-adjacent
`landing.rs`, `triageguard.rs`), so it waits for the owner's approval at submission.

## Decision

Where `[self] review = "agent"`, a protected change or weakening finding is judged by the trust
reviewer (#2939) on every path it can arrive by, and the owner is asked only on an objection, an
"unsure", a reviewer that could not run, or a change to the reviewer's own files:

- fix-forward repair: approve continues to verification; anything else sets the repair aside
  (no owner question mid-batch);
- conflict resolution: approve lets the merge go on; anything else holds it with the reviewer's text;
- `submit_change`: approve records the waiver and accepts; an objection refuses back to the agent.

## Why

The refusals gave the owner no say and the agent no way forward (batch #1590 sent a task back for a
correct repair of an exit script a member had just added); the holds and questions put every one of
them in front of the owner who cannot judge them. One reviewer on all paths removes the difference.

## Kept

The reviewer never approves a change to its own files. `triageguard` still refuses to answer trust
questions. The dropped-line audit and append-only check of the fix rung, and the weakening scan, are
unchanged: the reviewer sees their findings, it does not replace them.

## Risk

A reviewer that approves too easily now lets through what used to be refused. A repair of a base
protected file can be approved by the reviewer alone; the batch's own checks still verify it.
