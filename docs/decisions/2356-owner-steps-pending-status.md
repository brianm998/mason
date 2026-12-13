# 2356: owner steps accept a `pending` status

Status: accepted.

## Context

The Instructions dialog sends unticked steps as `skipped`. The owner will be able to send an answer (with pasted output) before every step is ticked, and the agent must not be told those steps were skipped.

## Decision

`steps_run.steps[i].status` accepts `pending` besides `done`, `skipped` and `changed`. The note for the agent reads `- not ticked by the owner` for it. A step absent from the list still reads `not reported`; other statuses are refused. Clients are changed by their own tickets.
