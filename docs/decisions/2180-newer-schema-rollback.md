# 2180: refuse a newer schema; roll back only to a runtime that can read the database

Decision: A binary rollback does not roll back the database, so a build refuses a newer `user_version` (a start that is neither a crash nor a run), and the loader rolls back only to a runtime whose recorded `COMPAT` (schema and event kinds) covers what the database holds; when none does it restores the pre-takeover backup (the live database is moved aside, never deleted) or runs nothing.

Why: before this, a takeover that migrated and then crashed for an unrelated reason made the loader roll back to a build that opened the same database, failed to decode one event, and died on every start, never using its backup.

Trade-off: decode now ignores trailing fields it does not know, so a corrupt payload with extra fields no longer fails decode; the self-test's `verify` and the golden replays still catch a payload that changes the world. Unknown kinds are not tolerated, because an unreduced event leaves a wrong world; rollback rules them out instead.

Also: `backup-for-<target>` holds the backup taken before `target` took over, so it is readable by the runtime that `target` replaced; a manual move back records none. A runtime built before this change is trusted only up to the schema on its last `healthy` boot line. Protected file `crates/daemon/src/update.rs` changes with owner approval (rollback guard).

Unverified: behaviour under real launchd; the Windows supervisor.
