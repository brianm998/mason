# 2659: the store's directory is a setting, moved once at start

Decision: `[store] dir` sets where `store.db` lives. If the database is still in the data directory, the daemon moves it at start under the single-instance lock: checkpoint, copy to `store.db.moving`, check `last_seq`, rename into place, then rename the old files to `.moved-<date>`. If anything fails, the original stays in use and the daemon starts.

Why: the owner chose (2026-12-15) to get fsyncs off the USB disk. A copy-verify-rename keeps the original until the new one is known good, and "new file exists" makes the second start a no-op.

Default: unchanged, except a new macOS install (no `store.db` yet) whose data directory is on another volume than `$HOME` gets `~/Library/Application Support/mason-store`.
