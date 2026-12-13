# 2394: the task timeline is derived on replay

The state history of a task (`Task::state_log`) is written only by the reducer's single writer of
`state_entered_at` and is not stored: the world is rebuilt from the event log, so every task has
its history back to its first event with no migration. The TIMELINE view returns unclipped
spans per task and leaves row packing to the clients, because the state filter decides it.
