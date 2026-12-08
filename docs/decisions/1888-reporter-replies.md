# 1888: reporter replies are read only for waiting tasks

Status: accepted.

The waiting marker is a file beside the refine files, not a store state, so it needs no migration and no new task state. The cursor is the wait start or the newest recorded reply, read 60 s early because the clocks differ; comment ids in the note store deduplicate. Reading only waiting tasks keeps the request count bounded and means a restart cannot re-announce: a recorded reply has already ended its wait.

Rejected: reading every proposed task's comments (a request per task per poll), and a cursor in the store (a migration for what the note file already records).
