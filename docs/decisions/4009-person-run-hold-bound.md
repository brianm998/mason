# 4009: a person's `mason run` can be bounded, and is not by default

Decision: `[order] person_run_hold_max_s` in `resources.toml` (default 0: never) stops a run
that is no task's once it has held `compile` or `test-suite` units that long while a test step,
check or landing has waited 5 minutes for them. Another pipeline's request, the self-update build
and a request with no client pid are never stopped. The holder is named on `overloaded:slots`
whether or not the bound is set.

Why: a manual run held the `test-suite` unit for 1 h 40 min and the queue waited behind it. Ending
a person's command is the owner's choice, so it is off until they set it. A separate slot for
interactive runs was rejected: it adds capacity beside a cap that exists to stop CPU thrash.

This changes budgets (leases and limits in `crates/daemon/src/sched.rs`), a protected file, and
needs the owner's approval.
