# 1926: batch_reopen_split waits for the batch phase

Decision: the test waits for a batch in phase `landed`, not just a landed task, because early landing marks a task landed while the batch is still red.
