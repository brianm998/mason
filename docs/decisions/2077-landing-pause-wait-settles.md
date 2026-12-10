# 2077: a test waits for the wait event, not only the state

Status: accepted (task 2279).

- A test of the restart guard waits until the task's wait is visible as its activity before it calls the guard. Reason: the wait is announced after the state changes, so the state alone is too early.
- No production code changes; the guard is right. The wait is a poll on state, not a clock check.
