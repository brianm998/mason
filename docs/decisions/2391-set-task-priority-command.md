# 2391: Priority changes by a typed command, with the rule sent as a flag

Status: accepted.

The monitors get `SetTaskPriority` instead of the raw API, and the task view carries
`can_set_priority`, computed from `State::priority_changeable`, so no client guesses from a state
name. Landed and canceled tasks refuse (the same set as before); a reopened task is no longer
landed and may change again. Rejected: a client-side state list (drifts from the daemon) and
allowing a landed task's priority to change (it has no effect and rewrites history).
