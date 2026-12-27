# 3875: a banner's motion identity leaves out its words

## Context

A notification row's `key` contains the banner's text, so that a dismissed banner whose text changes comes back. Animating on `key` would slide the row out and in at every countdown tick.

## Decision

`NotificationRow.motionKey` is used for motion and row identity only. For a daemon banner it is kind, project, mode, session and target, numbered when two rows share these. Other rows use their `key`. Dismissal still uses `key`.

## Consequence

A banner replaced by another with the same kind, project, mode, session and target, in one update, changes in place without motion.
