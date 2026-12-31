# 4570: a failed run with no failed job is reported as not tested

## Context

The CI watch judged only jobs that ended `failure` or `timed_out`. A run that ended `failure`
with its jobs cancelled, skipped or missing filed nothing, and the project card stayed green.

## Decision

- A finished run is "untested" when its conclusion is `failure` and no job is `failure` or
  `timed_out`. A job that only warns counts as tested.
- `agreement` untested runs in a row of one kind (push or full) file one `proposed` task,
  unless one with the same workflow is open. Any other finished run of that kind clears the
  count. `cancelled` runs are not looked at, as before.
- The jobs named are those that did not succeed, including known jobs of that kind that the
  run does not have.
- The project card adds "`<workflow>` not tested since `<date>`" to its line. It does not
  change the card's state.
- Excluded workflows are never filed or shown.
