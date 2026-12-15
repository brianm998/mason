# 2618: the coverage map keeps the shards that finished and no longer expires

Decision: this amends the decision that set the 7-day age (`MAX_AGE_SECS`).

- `read_map` keeps every valid shard file whatever the run's exit code and whether the run was cut
  at its limit; it is an error only when no file can be read, and then the error says
  "0 of N shards kept". A shard without a file leaves its tests out of the map, so selection runs
  them (unknown means run it). The prior map is not merged in for them: its function hashes
  would be mixed with the new commit's and could make a test look fresh that was measured on old code.
- A run cut at its limit (`record_cut`) writes the result files of the shards that uploaded them
  into the checkout.
- The shard job writes its file, prints "shard N wrote ...", kills every test still running and
  everything tagged `MASON_COVMAP_TAG` by it, and ends with `std::process::exit`. Each test is
  swept the same way when it ends, so a child it moved to a new session does not outlive it.
  `MASON_COVMAP_TEST_LIMIT_SECS` lowers the per-test limit (tests).
- `exit_runner_budget` tests are not measured (they stay pending, selection always runs them): the
  cause of their 900 s hangs was not found.
- `ALERT_AFTER` is 2. `load_fresh` returns the map whatever its age; staleness is judged per test,
  and an old map raises `stale_alert` after `ALERT_AGE_SECS`.
