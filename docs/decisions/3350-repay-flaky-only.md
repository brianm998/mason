# 3350: flaky-only repay runs are retried, not sent to develop

Decision: a repay run red only on flaky or quarantined tests keeps the debt open (the owner's
#3415 choice: a flaky run does not pay) but is no red of the code, so it goes back to test, not
to develop. Limit 2 retries, then it stops. Protected file `suites/debts.rs` is touched; owner
approval is needed.
