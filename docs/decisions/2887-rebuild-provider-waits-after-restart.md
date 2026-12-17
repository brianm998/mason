# 2887: rebuild provider waits after a restart instead of persisting them

Status: accepted.

Provider waits stay in memory. After a restart a recovered step re-enters its wait at the held account (the hold is already in the store) and records the wait again. A second store of the same fact could disagree with the hold. The cost: `since` restarts at the restart, so `[llm] move_after` counts from the restart.

A recovered session's wait does not move on a pause by itself (a running session is not cut off at a pause); an owner's `task move` or `move_after` does.
