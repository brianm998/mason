# 2393: ask the hold gate before every relaunch

Decision: `relaunch_gate` in `settle_all` asks `holds::gate` even when the lease is held, so a
pause or budget hold stops the next launch of a parked task. A session already running is not
stopped. No gate or budget verdict changes.
