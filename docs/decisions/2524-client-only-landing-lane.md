# 2524: client-only tasks land in a lane of their own

Status: accepted (stage s2749)

A task that changes only client code skips cargo at its own test step, yet shared a landing batch with Rust tasks and waited on, and could be held by, their cargo run.

Decision: each task has a lane. `clients` when every changed path, once its own new stage, decision and exit files are dropped, selects none of cargo-workspace, cargo-build, cargo-unit, clippy, fmt or client-conformance; `rust` otherwise (also for unmapped paths and for a change that is only own files). A batch holds one lane, the first task's by rank then id. Different lanes may run at once: the `parallel` cap counts per lane, and any shared file still refuses it.

Alternatives: a new `landing.toml` key (not needed, the existing cap is enough); an alternation counter (rank already orders the lanes).

Consequence: client tasks no longer wait on Rust tests; no suite a path selects is dropped.
