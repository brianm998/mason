# 4029: the base-red question waits at most 10 minutes for a session slot

Task #4267. The test step asks a model whether a task's red and the base's are one cause. It
ranks behind all pipeline work, so its wait for a session slot had no bound.

- The wait ends with the step (cancelled or superseded, or the daemon stopping), or after
  10 minutes. The session's own 600 s deadline starts once the slot is granted, as before.
- With no answer the red is judged by the comparison alone: the task's red stands.

Landing's blame question has no limit of its own: `on_red.cause_cap` already bounds the hunt.
