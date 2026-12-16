# 2686: one runner hold per GitHub run

Decision: a run is counted once; a lease replaces an adoption, and an adoption shrinks with
collected shards and ends when GitHub completes the run. Why: the count drifted above GitHub's
(18/18 while 12-13 jobs ran). Needs owner approval: touches sched.rs (budgets). Not verified live.
