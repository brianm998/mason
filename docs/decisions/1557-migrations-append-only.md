# 1557: store migrations are append-only, guarded by a lock file

#1494's merge put `held_proposals` before #1549's `ADD COLUMN base`, so live databases re-ran
the ALTER and every self-test failed. The step is now after it, and
`crates/store/migrations.lock` holds an FNV-1a hash per step; `tests/migration_lock.rs` fails
on any edit, removal or mid-list insertion. Not verified: `mason update --check` on the live copy.
