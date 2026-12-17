# 2820: the landing data carries why a batch or group is where it is

The daemon knows, when it plans, why a task was not in an earlier group (a predicted or resolved
conflict, the same behaviour, the other lane, a full group) and why the first group cannot start
(the lane's cap, or a file or suite shared with a running batch). It now sends that, with lane,
priority and rank, on `PlannedGroup` and `BatchLine`, so a client can draw it. Which tasks form a
batch and when is unchanged: the reasons are read after `select` decides. `may_run_alongside`
is now defined as `alongside_blocker(..).is_none()` so the two cannot drift. Touches protected
files (`crates/landing/**`, `crates/daemon/src/landing.rs`, `clients/features.toml`): owner approval.
Not verified: the Swift and Compose rendering (separate tasks).
