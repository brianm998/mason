# 2233: bound a started full-CI run to its share

Decision 1208 deferred only the start of a full run. We now also send `max_runners` = at most `gha_full_share`% of the pool (at least 1), overriding a larger schedule value, so a started run cannot exceed its share. The workflow already accepts `max_runners`, so no workflow file (protected) changes.

Trust: sched.rs and ci_schedule.rs are protected files; the change is needed to carry the bound and the display.

Not decided or built here: cancelling a full run for a waiting landing batch, and admitting batches ahead of a full run's jobs. The skip-over of a stuck head request exists already (#1960, #2109). Not verified against a real GitHub.
