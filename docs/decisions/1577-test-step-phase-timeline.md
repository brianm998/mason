# 1577: a test step records its phases and `task show` prints them

**Context.** A test step of an hour showed only "running suites; no output for 13 min". Where the time went (waiting for runners, fail-first, build, run, rerun) was in per-run files under `t/<task>/suites-r<run>/`, read by hand.

**Decision.** Each test-step run records, per suite, an ordered list of phases in a new table `step_phases` (append-only migration): `wait`, `fail-first`, `build`, `run`, `rerun`, with start and end (unix ms) and, for a sharded suite, runner units granted and wanted. `crates/daemon/src/suites.rs` writes them through `note_phase`; it records only and changes no verdict. `GET /tasks/<id>` returns them as `step_phases`; `mason task show` prints one line per suite and run, with a bracketed window from the run's first start, so suites that ran side by side (exit scripts beside cargo, #1582) show overlapping windows.

**Wait** is the time before a command ran: the lease for a slot, and inside a hosted run the part of the run's wall time that the host did not count as running (pickup, runner queue). Runs with no task (debt runs, landing batches) record nothing.

**Trust.** `suites.rs` is in PROTECTED; owner approval is needed. No gate, limit or verdict changes.
