# 1675: the Instructions dialog sends the answer as a typed `Answer` with `steps_run`

Decision: "Done: send answer" sends the protocol's `Answer` command with a new additive field `steps_run` (a JSON object as a string), not a raw `POST /tasks/{id}/answer`.

A raw call carries no actor, and the daemon takes the owner's identity from the connection for typed commands only; a paired owner on another machine would be refused with the monitor's local user name in the body. The dialog opens only for options with steps, the steps chat opens only when the owner first writes, and ticks are kept per card hash (the hash does not change when the agent revises steps) in memory only.

A step whose host, directory and command are unchanged keeps its state across a revision; a pending step in a sent answer is reported as skipped, which cannot happen because Done waits for every step.
