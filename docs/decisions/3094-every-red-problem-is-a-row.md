# 3094: the project card lists every red problem, each with its fix state

Decision: `project_health::problems(&Facts)` returns one `Problem` per error-level rule that
holds, worst first (a develop freeze, a red base, each red batch, each failed or stuck task, a
failed release). More than three failed (or stuck) tasks are one grouped row. `health()` is built
from the first problem, so `line` and `open` keep what old clients read; with several failed
tasks it still says "N tasks failed". Each problem has a `key` that stays while it is the same
problem and changes for a new one (`release:<project>:<build record id>`, `base:<project>:<sha>`,
`freeze:<project>:<since>`, `batch:<project>:<id>`, `task:<id>:<state_entered_at>`).

`problems::fix_state` is the one place that reads who is on a problem: `diagnosing` (a session
runs, or a recovery row `attached`), `ready` (a card waits, or a recovery row `card`), `fixing`
(an open task is the fix, a repair runs, or the recovery row is a waiting automatic retry),
else `none`. `ProjectHealth.problems` (field 4) carries the rows; fields are only appended.

Choices: a task's fix task is an open task among its blockers (what a card's `file_task` with
`blocks_task` leaves); a `waiting` recovery row counts as `fixing` only when its words name an
automatic retry (other waits, such as recovery sessions being off, read `none`); a red batch
speaks for any of its tasks that someone looks at; a group row is `none` while any of its tasks
is `none`. A running session has no diagnosis id yet, so `diagnosis_id` is 0 then.
