# 1336: send-backs are counted across steps and trigger a diagnosis, not a failure

Decision: a task sent back 4 times in all, or twice with one signature, starts its next develop
round with a fresh-eyes diagnosis note. Only the existing per-step `max_rounds` fails a task.

- Source is the feedback history, which an owner retry keeps; conflict send-backs are excluded
  (they have their own limit of 5).
- Signature = step + reason words without digits, so "3 tests red" and "7 tests red" match.
- Owner approved the change on 2026-11-27 (pipeline-health review). No protected path touched.
