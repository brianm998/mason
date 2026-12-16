# 2713: a reopened batch keeps finished results

Status: accepted.

A batch reopened in its first round takes the result of a check or GitHub suite run that finished and was collected before the restart, when the run is the same id, command and tree. A red result is kept too: it is a result. A run that was cut off, not collected or over another tree runs again, and each kept run is taken once, so a retry still runs. The store's `batch_runs` is not the source: it is written only after a whole verification, so a restart during a later step lost it.

Not kept: finished node runs of a landing (no result file is saved for them). Protected files `landing.rs` and `suites.rs` change; the owner approves them with this task.
