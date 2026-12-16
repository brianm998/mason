# 2757: Keep test times per host and balance shards on GitHub's

A test run on a node is slower than on GitHub, and mixing them made shards uneven. Times are now
recorded with their host and kept per host. Shards use GitHub medians, then rows from before the
column existed, then the suite median. Estimates of a run's time on any host keep all rows.
