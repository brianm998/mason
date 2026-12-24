# What an update keeps

## The promise

From the first beta on, updating MASON from any published release keeps your tasks, their
history and your configuration. The update needs no conversion by hand.

This covers the database, the files in the configuration directory (`daemon.toml`,
`providers.toml`, `update.toml`, `notify.toml`, `resources.toml` and the project registrations)
and a project's `.mason/`.

## Removed and renamed settings

A setting that a published release accepted is not dropped silently. If it is removed or
renamed, the old name keeps working for at least two published releases and at least 90 days,
with a warning that names its replacement.

## Monitors and the daemon

The daemon serves clients that speak its protocol version or the one before it, so a monitor
and a daemon need not be updated at the same moment. An older monitor is refused with a message
that says to update it.

## What is not promised

- **Going back to an older version**, other than by the automatic rollback after a failed
  update. An older build refuses a database that a newer one has migrated.
- **Plugins** (`.mason/extensions/`). The [plugin protocol](plugin-protocol.md) carries its own
  version.
- **The raw database format.** `store.db` is MASON's own; read it through the CLI and the API.
- **Releases before the first beta**, except as the tests below cover them.

## Restoring the backup taken before an update

An update that MASON makes itself (`mason update`, or an automatic update) first copies the
database to `runtimes/backups/store-<time>-<from>.db` in the data directory
(`~/Library/Application Support/mason` on macOS, `~/.local/share/mason` on Linux). The newest
five are kept (`[backups] keep` in `update.toml`).

**Installing a newer package by hand takes no backup.** Stop `masond` and copy `store.db`,
with its `-wal` and `-shm` files if they are there, before you install.

To go back to the version and the database from before the last update:

```text
mason update --rollback --restore
```

Everything recorded since the update is lost. If `masond` does not start, restore by hand:

1. Stop `masond`.
2. In the data directory, move `store.db`, `store.db-wal` and `store.db-shm` somewhere else.
3. Copy the backup you want from `runtimes/backups/` to `store.db`.
4. Install and start the version that the backup was taken from.

## How this is tested

Each published release has a fixture in `crates/store/tests/fixtures/releases/`: a database
and configuration written by that release's own binaries, made by
`crates/store/tests/fixtures/make-release-fixture.sh`. Every build's tests open each fixture, read its
tasks and load its configuration files. So the promise is checked for the settings and records
the fixtures hold, not for every setting a release ever accepted. Run the script for each new
release and commit its directory.
