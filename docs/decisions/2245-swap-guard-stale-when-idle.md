# 2245: the swap guard treats swap as stale when the node is idle

Amends decision 1812 (the level and why stay; how it is used changes).

Swap over `max_swap_used_gb` now refuses only when the node is under real load: `jobs_running > 0`.
Pressure above normal already refuses earlier in `why_not`, so that case keeps its own reason.
With 0 jobs and normal (or unknown) pressure the swap is stale: macOS does not give swap back until
a reboot, and nothing can lower the reading while nothing runs. The node accepts, and the status
`memory` object carries `swap_stale` and `swap_note` ("stale: nothing running"); `mason node status`
prints the note. `max_swap_used_gb = 0` stays off and unknown readings never refuse.

Why 2098's rejection of loosening does not apply: that was about loosening the guard under load.
This only stops refusing where the guard has no job left to protect; the pressure check still
stops new jobs when memory tightens, and the refusal with jobs running is unchanged.
On 2026-12-11 marmot sat refusing with 0 of 6 jobs and 4 GB of swap left from 2026-12-07.

Not in this change: a swap-growth signal (needs the previous poll's reading kept in daemon state).
