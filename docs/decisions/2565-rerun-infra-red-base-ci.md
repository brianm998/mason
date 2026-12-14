# 2565: the release gate reruns infrastructure-only reds once

Status: accepted (task 2804)

## Context

A base-branch run red only because GitHub never gave a job a runner refused the release gate, and
a task asked the owner to rerun it by hand.

## Decision

- If every red job of every red run is infrastructure by `ci_infra::judge` (and the project's
  `infra_patterns`), MASON reruns the failed jobs once per (run, attempt) and the gate waits.
- Infrastructure again on attempt 2, a real failure, or unreadable jobs: red as before, with the
  job and reason named.
- `gh` owner steps must carry `-R`/`--repo`; the card is refused otherwise.

## Consequences

The gate's verdict changes only for infrastructure reds. It makes one extra GitHub call per red
run, and one rerun per attempt.
