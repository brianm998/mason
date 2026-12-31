# 4579: a check with nothing to start it is started once more, then refused

Task #4812.

**Rule.** A check is lost when, for 10 minutes on the wait's clock, it has no command out, no
lease, no request waiting in the broker and no named wait. The first time it is given up and the
same call is run again (which ends whatever of the old run still waits). The second time the
agent gets a red answer that says it is a fault of MASON.

**Named waits** are the legitimate ones the broker does not queue: a node, a GitHub runner, a CI
job, a daemon takeover's drain, the base merge and the agent's session slot
(`crates/daemon/src/checktrace.rs`). A new wait of that kind inside a check must take a guard, or
it will be treated as lost after 10 minutes.

**Trade-off.** Listing the legitimate waits can miss one, which costs a second start and then an
error. Treating any open step wait as alive would have been simpler, but the case that led here
had a wait on display with nothing behind it.

No limit, budget or lease changes. `sched.rs` gains a read of what one task holds, a map of each
request's task, and repeats the wait text.
