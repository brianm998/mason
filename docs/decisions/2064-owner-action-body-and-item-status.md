# 2064: Owner-action tasks write their body at filing and report item status in the task view

Status: proposed (task 2249)

An owner-action task's checklist lived only in the task JSON, so the owner saw an empty task. The
filer now gives a required summary and MASON writes the body once, at filing, from the summary
and the checklist: how to tick each item, whether MASON can check them, and every item. The live
state is not in the body; it is in `TaskDetailView.owner_action` (and the task JSON), computed
from the same presence check the re-check uses, read from a per-project cache so a view never
calls GitHub.

The body needs the task's id for its tick commands, and the id is allocated by the reducer. The
body is written with a fixed mark that the reducer replaces with the id it allocates. The
alternatives were an extra edit event after filing (it would show the task as edited) or reading
the next id before emitting (racy without holding the emit lock).

Steps that are not secrets use the same checklist with `scope = "manual"`: never looked up, done
only by the owner's tick. This keeps one checklist, one tick command and one close rule for every
owner step.

Not verified: no live GitHub token was used; the monitors do not draw the field yet.
