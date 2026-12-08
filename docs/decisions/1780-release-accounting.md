# 1780: Release accounting is a snapshot, placed by files

Status: accepted (stage 1790, task 1686).

Each train needs numbers kept current: landed since the last public release and since the last build, in flight, and waiting on a person. Waiting never blocks a release.

## Decisions

- **No new field on `Task`.** `crates/core/src/task.rs` is protected and a train, label or kind there would need the owner. A task is placed by what it changes: the plan's file list, else its branch diff so far. A task that cannot be placed counts for every train, so a release is never told that nothing is coming when something might.
- **Landed means files in scope, not PRs.** Star and ReelVault land without pull requests. A commit counts when a file is in the train's scope and it is not a bump. A merge named `Merge branch 'mason/<project>/tNNNN'` gives the task; any other commit is listed as untasked.
- **Pure rules in `crates/releases`, gathering in the daemon.** The crate holds the classification and has no I/O; the daemon reads git, tasks, cards and blockers.
- **Never inside a view.** A recompute is queued on the blocking pool from `Daemon::emit` for events that can change a number, and coalesces. The view reads the snapshot.
- **Deferred.** The `train:` front-matter key (parsed, not stored), owner-action tasks (#1694), and the land record as a second source for the task of a commit.
