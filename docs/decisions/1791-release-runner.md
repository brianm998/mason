# 1791: the release runner

Decision: a state machine in the daemon turns "build N of this train" into a ready draft, or into a failure with its cleanup done and what is safe to do next. It never makes anything public.

Choices:
- **Record first.** `ReleaseBuildCreated` is written before any step, so a build number is never handed out twice. A refused gate or version still spends its number; the failed step says why.
- **Pure rules, thin runner.** Gates, cleanup, retry, resume point and lock key are pure functions in `crates/releases`. The runner gathers facts through `Host` (git, MASON's checks) and `Ledger` (events), so the same code runs over the daemon, a store in a test, and the fake provider.
- **MASON creates the draft** (decision 1665), in `push`, before the tag. `create_draft` finds the release of the tag first, so a re-run never makes a second one; it is created as a draft and never `make_latest`. The `draft` step only confirms it.
- **Never decide "nothing was uploaded" while a run may be going.** After the tag is pushed, a failure that cannot be tied to a finished run is `unconfirmed`: tag, draft and bump stay.
- **A pushed tag is never moved.** A retry runs the failed jobs again into the same tag and draft, or makes a new build with the next number. The engine lets a provider run attached to a `failed-after-upload` build reopen it, so the re-run is the same record.
- **Only the runner's own tag is deleted**, and only one it recorded as pushed: a push refused because the tag exists is somebody else's tag.
- **The bump is a compare-and-swap, not a landing task.** It lands only as a fast-forward of the base, so a landing batch that got there first wins and the build fails before upload. Routing it through `landing.rs` would touch protected files and waits for the owner; PR modes and release-branch trains are not built.
- **Locks.** One build per train; trains whose bump commits go to the same branch share a lock.

Not verified: see `docs/stages/s1801.md`.
