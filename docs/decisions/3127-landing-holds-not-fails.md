# 3127: landing holds for the environment; the build decides a semantic finding

Decision: an infrastructure failure (no runner could take a check, a node failed for its own
reasons, git did not answer for the pre-queue checks, a wait cut short) is a hold, not a failure:
the task stays in landing, a condition says why, and the step is tried again after `env_retry`.
Nothing is charged to the task and it is never sent back for it. A base `landing.toml` this build
refuses is a hold too: the last configuration this daemon accepted keeps being used (the tasks
hold when there is none), with a condition naming the file and key. A semantic finding of the
pre-check no longer sends a task back: it is recorded, the task is batched, and the batch's
build floor decides. Green: it lands with a note. Red: that task is blamed first and goes back
with the finding and the compiler errors.

Why: in 7 days 124 landing attempts failed or went back for reasons that were not the task's (42 lint
"no result", 39 audit "superseded while waiting", 28 "not configured" in one half minute, 15 lint
"failed twice for the environment"), and 96 send-backs on 25 tasks (18 escalations) came from a
semantic check that matches a struct by name and so is false for a same-named struct elsewhere.

Not decided here: a persisted last good config; whether the exact-name check should be made
module-aware (the build now decides, so it is only a hint).
