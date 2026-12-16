# 2738: Landing estimates a green case and a red case

Decision: the finish time of a batch is given as two numbers, not one: when it lands if every round from here is green, and what each red round adds (counted from the next round while the batch is red). Suite estimates compare only runs of the same pick band and give a p50-p90 range.

Why: batch lengths over five days were 32 min (landed in round 1), 55 min (round 2) and about 4 h (abandoned in round 2); one figure cannot describe that. A median over smoke, narrowed and whole runs said "~3 min" for a suite that took 10-30 min.

Consequences: a suite without enough like runs has no estimate and a batch with no estimated suite shows none, rather than a wrong figure. The first green estimate of each batch is kept with the actual finish, and `mason landing` shows the recent median miss, so a drifting estimator is seen. Trust files touched: `clients/features.toml` (a new `[feature.landing-eta]` table, as the task asked) and `schemas/mason.proto` (new fields). `landing.rs` is not touched.
