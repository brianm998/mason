# 2698: no global lock across slow I/O; errors that stop a loop retry instead

Status: accepted (task #2932).

A stalled USB disk, or a process frozen at `_dyld_start` while syspolicyd is down, froze every
caller of the broker, the shed and the project repository lock, and an update could sit in
"building" for ever. So: probes and process launches run outside those locks (state is copied
under the lock, results applied after, and what changed meanwhile is ignored, as `Broker::pass`
already did for lock files); `masond compat` gets a deadline; a filter's stdin is written inside
its timeout.

A poller's "permanent" error (401, 404, 422) is raised as an alert at once but retried every
`max_backoff_s`, because a 401 right after a reboot is transient and the owner's rule is that an
error must never stop the pipeline. Success clears the alert.

Housekeeping that scans large directories moves to every fifth sweep pass; the checks for missed
work stay on every pass.

Protected files touched: `crates/daemon/src/update.rs` (`write_compat` deadline). `landing.rs` is
not touched.
