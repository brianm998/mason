# 2952: tasks that qualify alone land in one batch

Under `verify = "after"` each task that qualified alone became its own batch, paying its own lint,
build, push and post-land run, and the solo batches raced each other's pushes. Now every task that
qualifies alone (and is not kept apart from another in the group) goes in one `solo` batch. The
group is checked with `plan::may_run_alongside` against the running batches like any other batch:
if one overlaps (or the `parallel` cap is reached) the tasks stay queued and are looked at again.
Tasks kept apart from a member stay queued for the next group. Forced and land-now tasks still
land in a batch of their own. `landing.rs` is protected; owner approval is needed.
