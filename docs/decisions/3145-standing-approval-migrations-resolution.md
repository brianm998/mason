# 3145: standing approval for append-only migrations.lock resolutions

Decision: a conflict resolution whose only protected-file changes are files the `migrations`
resolver handles and that are in `append_only` (today `crates/store/migrations.lock`) is approved
automatically when the base's lines are first and unchanged and the new lines are well-formed,
distinct hashes. The hold is recorded approved by `standing:migrations-resolver` with an
intervention (`standing_approval_migrations`). Any other protected file or weakening finding in
the same resolution waits for the owner as before, with the same message.
Switch: `[resolve] auto_approve_migrations = true|false` in `.mason/landing.toml` (default true).

Why: 2026-12-12..19 about 110 task-hours went to landing waits on exactly this mechanical merge.
The owner approved it in the 2026-12-19 landing review (K3).

Not verified: the store's `migration_lock` test is not run at approval time; the check reads only
the lock's shape (16 hex digits per line, no duplicates). The test step and batch still run that test.
