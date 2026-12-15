# 2633: guards for state that only the success path clears

Status: accepted (the spawn guard is a gate; the owner approved it on 2026-12-15).

An error must never stop the pipeline. A panic in a bare thread or inside a wait left a flag, claim or lease set until masond restarted. Each such site now clears its state in a `Drop` guard (or `catch_unwind`), and a new exit script keeps bare spawns from growing.

- Guards over `catch_unwind` where the state lives on the stack (waits, leases, collector slots, claims): they also run on the path that never panics.
- `catch_unwind` where the body is a whole thread (update threads, watcher, measurers, sampler).
- The update threads do not touch protected `update.rs`/`landing.rs`: `guard_update` sets the phase from outside.
- A stale thermal reading is treated as missing, never hot.
- The spawn guard counts per file with a reason. Existing spawns are grandfathered as "not audited"; they are the follow-up.
