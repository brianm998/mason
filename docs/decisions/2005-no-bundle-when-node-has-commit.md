# 2005: A node that has the snapshot commit is sent no bundle

Status: accepted (task 2196).

## Context

Self-update builds sent to a node failed with `fatal: Refusing to create empty bundle` whenever the node already had the commit, because `send_snapshot` excluded every base candidate the node has, the snapshot included. Every such update fell back to the coordinator's build script.

## Decision

- When the node reports it has the snapshot commit and no base tag goes with it, `send_snapshot` sends nothing and succeeds; the job starts against the commit the node has.
- A node whose mirror lost the commit after all answers the job with `Lacks`; callers already retry once with a `full` bundle, so no new path is added.
- A bundle with a base tag is left as it was: it always carries at least the base ref.
- The node side of sending is behind a small crate-private trait (`SnapshotNode`) so tests use a fake node; `send_snapshot`'s signature is unchanged.

## Not verified

Not run against a real node; covered by unit tests with a fake node and a real git repository.
