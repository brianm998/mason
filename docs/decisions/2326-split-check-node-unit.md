# 2326: a split check holds its node unit only while node shards run

Decision: release the node unit through the existing `Grant::give` / `ask_again` instead of a new
broker call, so `sched.rs` (protected) is untouched. Shards GitHub has not been granted a runner
for are taken back by the node when it has a free job slot; a shard handed to GitHub stays there.
Shards go to GitHub only while the pool has free units now. Alternatives rejected: cancelling
GitHub shards for the node (as `gha_hop` does not), and raising `max_jobs` (the stopgap).
Not verified: a daemon-level run with a full fake GitHub pool.
