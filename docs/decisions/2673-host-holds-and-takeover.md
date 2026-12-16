# 2673: every step host records its holds, and a restart hands them to the recovered step

Decision: a test step's host (and a suite's hosted run) writes `holds.kv` beside the host; a daemon that starts while the command still runs counts it, locks its devices again, and gives its adopted ledger entry to the step recovered for it instead of queueing a second request.

- `crates/daemon/src/hostholds.rs` owns the record: label, units (`uses`), `devices`, `task`, `run`, `step`, `limit_s`. The local agent check, `jobs.rs::run_command_on` and `suites.rs::run_hosted_once` write it right after the host is spawned.
- `Broker::adopt_hosts_with` also takes each recorded device with `Leases::try_take`, keeping the `DeviceLease` in the broker by host directory. A device someone else holds is logged as a host conflict and returned to the caller.
- `Broker::take_over_host(task, run, needs, rank)` turns the `Meta::Host` entry of a running host of that run into the step's `Lease` (same ledger id, units unchanged, `held: None`). Only when the entry covers every unit asked for and the request is not exclusive; otherwise the step asks as before. The lease's release frees the units and the devices; the ended-host sweep leaves an owned entry alone.
- `Daemon::recover` starts the limit watchdog (`jobs::watch_limit`, the same thread a step starts after its lease) for every running host whose record names a recovered run, so a hung command is stopped at its limit while its job is still queued.
- The watchdog thread also ends when its host is no longer running.

Not done, and why:

- `run_hosted_once` is not given its attempt's lease, so a suite's record carries the device (read from the `MASON_DEVICE` prefix of its command) but no units, and a recovered suite attempt asks for its own lease and device as before.
- `CLAUDE.md`, "Config edits": the rule "every restart re-queues the in-flight test steps" is no longer true of a test step with a local host. Owner's call: delete the rule once a few restarts have been seen to keep their test steps. This change does not edit `CLAUDE.md`.
