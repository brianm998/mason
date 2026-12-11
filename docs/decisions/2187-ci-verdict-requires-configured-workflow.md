# 2187: the landing's CI verdict requires the configured workflow

Status: accepted (owner approval needed: `landing.rs` is protected and this is verdict logic).

## Decision

A landing's CI is verified only when the configured workflow (`[ci] workflow`) has a completed run on
exactly the candidate ref (id above the floor read before the push), every `[ci] required` job (or
status context) succeeded, at least one job of the configured workflow succeeded, no run failed and
the commit's combined status is not `failure`/`error`. Runs, check runs and jobs are read in full
(100 per page, `Link: rel="next"`). Anything missing is pending until `timeout_s`; an all-skipped
workflow or a skipped required job is "not verified": the batch is held with an alert, no task is
blamed.

## Why

A fast unrelated workflow, an all-skipped workflow, a red check on page two, or a required status
reported outside Actions each gave green. Pending-until-timeout was chosen over red for missing
pieces because GitHub lists runs late and a path filter is no fault of the tasks.

## Alternatives

`CiState::NotVerified` was not added: it would touch every `CiState` match in five crates. The new
`CiVerdict` wraps `CiState`, and the landing maps "not verified" onto the existing infrastructure red.

## Not verified

Behaviour against live GitHub, and exit scripts that run a `workflow = ...` CI against `fake-github`
without runs carrying `path`/`workflow_id` (none found by search; they would now wait).
