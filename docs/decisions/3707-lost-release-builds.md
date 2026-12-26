# 3707: what counts as a lost or a slow release build

Task 3759.

## Decision

- **Lost**: the provider says the run ended (or no longer knows it), 10 minutes have passed since
  it first said so, and one try to follow the build again has not recorded an outcome by the next
  look. A lock somebody else holds counts as that try failing, except while the build rests for a
  GitHub runner.
- **Slow**: running longer than the larger of 3 hours and 3 times the median of the train's ready,
  never retried builds; with fewer than 3 of those, 3 hours. Time at the `gate` step does not
  count. A retried build counts from the step its retry started again. A build waiting for a
  runner does count.
- A provider is asked about a build at most every 5 minutes. A provider that cannot answer, or
  cannot be set up, raises nothing new and clears nothing.
- Both are warnings, in every place: no error level, no problem row, no fix offered.
- The watchdog records no outcome and cancels, reruns or deletes nothing. A build it follows again
  is driven by the runner's usual path, as after a restart.
- On the Releases card the warning takes the failure's place, with outcome `unconfirmed`, so the
  clients of today draw it as a warning. A train with a failure says it under `problem` instead.
