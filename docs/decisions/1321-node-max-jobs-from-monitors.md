# 1321: a node's max_jobs is set through the daemon, in daemon.toml

Decision: the monitors and CLI change `[nodes.<name>] max_jobs` by a daemon route that edits the
owner's daemon.toml, rather than keeping a second copy of the setting in the store. The file stays
the single source: hand edits and the route agree, and the poll reads it live.

- Only `max_jobs`, only owner, only for a paired node, checked by the file's own rule.
- What a node uses is still the strictest across coordinators, so a lower value held by another
  coordinator wins; the reply says so instead of pretending the change took effect.
- Lowering below running jobs stops nothing; the row says new jobs wait.
