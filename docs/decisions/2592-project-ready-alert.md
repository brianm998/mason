# 2592: project_ready alert, raised from the notify sync

Decision: the alert is a normal table alert fed in `notify::sync_table`, beside the pipeline
review's, and the record that it was raised lives in the plan stored in the design session's brief
(`_plan.announced`), so no migration is needed and `attention.rs` stays untouched. The alert is
listed until acknowledged; after that it is no longer produced, so its row clears.
