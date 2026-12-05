# 1634: a node hosts the model server; the coordinator sizes the node's jobs

Status: accepted (task 1636).

Decision: a node advertises a model server in `[nodes.<name>.llm]` (`server`, `port`, `model`,
`memory_gb`, `jobs_while_loaded`). A `claude` account says `node = "<name>"` instead of `endpoint`;
the coordinator resolves it to the node's existing address plus the table's port, and the
availability probe of decision 1626 runs there. The node reports the server's state and loaded model
in its status (`llm`). While an account that names the node holds a session, the **coordinator**
sends the node `max_jobs = min(max_jobs, jobs_while_loaded)` in its ordinary status poll, and the
configured value again once no session uses it. `mason provider bench <account>` measures an account
and records `speed_tps` and a history.

Why: the node already takes its `max_jobs` from the coordinator with every poll, and the coordinator
alone knows which sessions use the model, so capacity needs no new protocol field, no node-side
session count and no change to `sched.rs` or `crates/resources` (both protected). The same table is
read on both machines: the node reports from it, the coordinator resolves and sizes from it.

Consequences: the change reaches the node with the next poll (`status_every_s`, five seconds by
default), and a job already running is not stopped, only no further job starts above the lower limit.
A node that is not paired, or has no `[nodes.<name>.llm]` on the coordinator, holds the account as an
`outage` with the reason. The model server's port must be reachable at the node's address; a node
reached through a loopback relay needs that port relayed too (not verified here). A node finds its
own table by host name, or uses the only one.
