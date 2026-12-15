# 2632: match a suite's OS to its runner; bound waits with nowhere to go

Decision (owner, 2026-12-15): a Windows or Linux suite never falls back to a Mac. A run that has
no place waits up to a bound, then ends as "no result (infrastructure)". Implemented here for node
coverage (`covers`), the local decision path and the held-back GitHub wait (2 x `pickup_timeout`).
The configurable `no_place_wait` and the remaining paths are follow-up work.
