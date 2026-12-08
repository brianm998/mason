# 1825: release failures are classed, alerted, and optionally fixed by a loop

Decision (task 1705): a failed build keeps its outcome name (`failed-before-upload`,
`failed-after-upload`, `unconfirmed`, `cancelled`) and also has a class that says what to do:
gate-refused, build-red, signing, upload, store-timeout, unconfirmed, cancelled. A failure spends a
build number, never a version.

- Alerts reuse the landing attention table (`Landing::raise`/`clear`), so routing in the protected
  `attention.rs` is unchanged. The key is `release:<build id>`, the kind `release`.
- The release-fix loop is per train, off by default (`[train.fix] enabled`), and only for the two
  classes a code change can mend (gate-refused, build-red). One task per red build, a rebuild only
  after that task lands, `attempts` rebuilds per chain (default 2, at most 5), then an alert.
- The loop stores nothing new: task, rebuild and attempt count are read from the task body marker
  and the build triggers, so a restart or a repeated pass cannot file or build twice.

Not decided here: how the daemon gets a `Runner` for a project (the loop is callable, not yet
called in production), and a provider field for signing and store-timeout.
