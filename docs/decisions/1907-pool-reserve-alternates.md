# Runner pool: a lapsed reservation reserves again (#2109)

Status: accepted, pending owner approval (touches `crates/scheduler/**`).

#1960 made a runner request stop reserving after `order.pool_reserve_max_s` so it
cannot block the queue. It never reserved again, so in a pool kept full by 1-unit
requests a request of N > 1 units starved (#2084 waited 47+ min).

Rule: the request alternates in periods of `pool_reserve_max_s` counted from when it
started waiting. Period 0 reserves, period 1 is lapsed (smaller requests may pass),
period 2 reserves again, and so on. Pure function of `now - since`, so no new state.
While reserving, freed units collect for it. Debt ordering is unchanged. A wait in an
even period of 2 or more shows `reserving again` in `mason resources`.

Not done: letting `wait_for_grant` accept fewer units under a longer limit (optional
in the task). Not verified: behaviour on the live daemon; only the pure planner tests
and the daemon exit script.
