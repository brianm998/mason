# 1722: a session waiting at a provider limit can be moved to another account

Status: accepted.

Decision: the wait is shown with the account and the expected end; `mason task move` and `[llm] move_after` end it by starting the step again on another accepting account, in the same worktree, in a fresh session whose prompt carries a bounded handoff note (see docs/stages/s1732.md for the bounds).

Why: a provider's session id cannot be resumed by another provider, so a move is a new session; the note, the diff and the worktree carry the work. A move is offered only when the proxy would accept a session on another account, so it never queues behind a second limit.

Alternatives: a new `Activity` variant (touches every reducer and monitor; the hold's sentence is read by tests and alerts); moving by cancelling and retrying the task (loses the worktree state the step had).

Consequence: `moves-done` in the task folder changes the session key after a move; the account chosen for the task changes with it. `move_after` is off unless set.
