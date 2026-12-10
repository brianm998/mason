# 2007: under coordinator_only a `mason run` that needs a class with limit 0 is refused, not queued

Status: accepted (task 2198).

With `[nodes] coordinator_only = true` this Mac runs none of the pipeline's work and its
`compile`, `test-suite` and `test-small` limits may be 0. A `mason run --needs` naming such a
class can then never be granted, so the daemon refuses it at `POST /leases` (HTTP 409, the class
and the switch named), and refuses a lease already waiting on its next poll when the switch is
turned on or the limit is set to 0 under it. `mason run` exits 78 for a refusal, without running
its command; 78 (EX_CONFIG) is far from the codes commands usually exit with and from the 128+N
of a signal.

Without the switch a limit of 0 stays an owner's temporary pause: the request waits as before.
Every waiting party now carries a `reason` when its wait can never end as things stand (`TooBig`,
`Unknown`), so the monitors' "Commands with no task" rows tell such a request from a queued one.

The refusal lives in `http.rs` and `place.rs`, not in the protected broker (`sched.rs`): it is a
policy of who may ask, read from the existing `Broker::limit` and the live `[nodes]` switch, and
the broker's own queue is unchanged. The uses of each open lease are kept on the daemon for the
poll check, because the broker has no public accessor for a waiting request's needs.

Any class whose limit is 0 is refused, not only machine classes: under the switch a request for
an LLM or runner class at 0 would wait for ever just the same.
