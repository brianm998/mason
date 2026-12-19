# 3084: a base check of named failures runs every crash boundary

Status: accepted (touches `suites/**` verdict logic; owner approves).

A skipped sampled boundary passes, so a base check in another run saw green for a red the task
saw. Named-test base checks and reruns now set `MASON_CRASH_ALL=1`, and a skipped boundary in a
named base run counts as not run (Unknown), never green. This only makes the check stricter.
