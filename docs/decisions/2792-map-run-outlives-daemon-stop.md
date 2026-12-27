# 2792: a coverage map run outlives a daemon stop

Decision: when masond stops, the coverage map's GitHub run is left going (`StopWhy::Detached`: no cancel, record and ref stay). The next covmap pass finds the unfinished record (`remote::live_run_ids`), takes its commit from the id (`covmap::adoptable_tip`), and runs `execute` with the same id, which collects the run. A newer tip does not start another run while one is out, and the back-off does not hold the attach.

- Why: a map run takes 1-2 h and masond started 14 times in 31 h, so a run cancelled on every stop could not finish (the map was 145 h old).
- Every cancel MASON sends writes `cancelled_by` (`shutdown`, `owner`, `limit`, `pickup`, `backstop`, `superseded`) to the run record. The "ended without a result artifact" message reads the jobs' step conclusions: a `run` step that was cancelled says "cancelled during the `run` step, by X (or not by MASON)"; only a run that never reached the step is called a setup failure. The covmap alert carries that text through `last_error`.
- A detached stop is not a map failure (`Ok(None)`, no failure counted). The reaper reads the map's record directory as a root, so the backstop does not cancel the left run as untracked.
- Not verified: a real GitHub run across a real restart; the fake-GitHub tests cover the record handling. The tests are unit tests in `remote.rs` (`tests::covmap_restart`), not `tests/it`, because the fake GitHub is private to those tests.

**Amended 2026-12-26: a run made on this machine does not outlive it.** It works inside the daemon, so a
restart ends it, and the mark it left (`out_since`) held the next run back for 2 h 10 min. A daemon now
drops a mark it found at its start just before its first look, unless a GitHub or node run has a live
record. It waits for that look because the lost run's tests may go on for some seconds in the same folders.
