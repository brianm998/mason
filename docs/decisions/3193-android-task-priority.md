# 3193: Android task priority

The phone reads the level from `TaskRow.priority` only and keeps no optimistic value: choosing a level sends
`set_task_priority` and the row follows the daemon's next update; a refusal is shown from the pending-command
error. The decision logic (which word, which row kind) lives in core `TaskPriority` so it is testable without a device.
The task-priority-change feature keeps a `platform_reason` since only Android is done.
