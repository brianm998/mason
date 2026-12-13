# 2284: fetch_ci looks runs up; batch-red reasons carry links

Status: accepted (waits for owner approval: protected files).

## Context

An agent could read CI logs only with a run number. Star #2366 asked the owner for one because its ticket carried a commit, a job and a batch number only.

## Decision

- `fetch_ci` without `run` takes `commit`, `branch`, `workflow`, `job` (one at least) and lists up to 12 newest runs of the task's own repository, with the named job's id and conclusion. With `run`, the lookup fields are ignored.
- Batch-red reasons that name CI jobs end with each job's page address, run and job numbers.
- Triage looks a run up before escalating a question for a run number.
- A base check that CI answered with nothing (cancelled, timed out) is "could not be checked", not "same failure".

## Consequences

Lookup costs one list request, plus one jobs request per candidate run (at most 20) when `job` is given.
