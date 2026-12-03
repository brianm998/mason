# 1600: re-dispatch a landing CI run that shows no job

Status: accepted (owner approval needed: `landing.rs` is protected, "guards: batching").

## Context

Star batch #1106 saw no job for 30 minutes; the landing raised `ci-stuck`, a diagnosis found nothing in the code, and the batch took about 3 h. #1441 (decision 1460) re-dispatches a run whose jobs are all queued; a run with no job detail got an alert at once.

## Decision

Treat "no job detail for the whole stuck stretch" like "no runner": re-dispatch once, record it in the batch note (saying whether any workflow run existed), and after that raise `ci-stuck-outside` with "CI never started", which no diagnosis reads.

## Consequences

Only re-triggers CI; nothing lands without a green CI. A system that never reports job detail now gets one extra dispatch per batch, then the outside alert instead of a diagnosis.
