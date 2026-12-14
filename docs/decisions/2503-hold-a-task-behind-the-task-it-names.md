# 2503: hold a task behind the unlanded task its agent names

Status: accepted, pending the owner's OK (see below).

An agent that asks to return to exploring and names a task of the same project that has not landed (in its reason, matched against "after #N" or "--after N", or the body's Coordinate paragraph) gets the task parked in the queue behind that task, through a new `HeldBehind` event, and the return is not counted. This lets an agent make the scheduler add a blocker, which the owner's `task block` did alone before; it is limited to the same project, to tasks that have not landed or ended, and to a task that does not create a cycle. Filing warns about the same hint (and refuses with `--strict-after`) instead of acting.

Not verified: the behaviour on a running cluster; only the tests listed in s2728.
