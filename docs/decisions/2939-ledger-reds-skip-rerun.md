# 2939: A failure the ledger holds is not rerun

Status: accepted

Decision: a trusted run (`trust_base`) excuses a failure that the known-red ledger holds, unexpired and with the same normalised first error, before the immediate rerun, and runs it neither again nor at the base; this holds for task test steps as well as landing.
Evidence: on 2026-12-17 about 36 ledgered daemon tests, several failing only after a 900 s timeout, cost every task step three runs each; one task spent 59 min in the rerun phase.
Alternatives: keep the rerun (pays three times); excuse by name alone (a known-red test broken in a new way would pass). A different first error is therefore not matched and is rerun as before.
Exception: in a task step, a ledger entry whose fix task is this task (`basecheck::own_tests`) is never excused by the ledger; it is rerun and judged as before, so a fix that fixed nothing cannot land. Landing is unchanged.
