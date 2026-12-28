# 4005: a workflow-approval wait is an owner wait, not a stuck task

Context: a test step with an unapproved workflow edit and no node to run a suite waits for the
owner. Health reported it as a stuck task and a stuck host (task #4244).

Decision: it is its own note, `wait-approval:<id>`, naming `mason task approve-protected <id>`.
It raises no `stuck:*` finding, however long it lasts. It is not a capacity wait.

Consequence: a wait the owner never answers stays a note until it is approved.
