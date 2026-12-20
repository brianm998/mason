# 3146: the basecheck_coordinator node pins its memory readings

Decision: the loopback node of `basecheck_coordinator` runs with `MASON_TEST_MEM_PRESSURE=1` and
`MASON_TEST_SWAP_USED_MB=0`, so a busy host cannot make it refuse the base check.

Why: the node's availability reads real memory pressure; every other node test already pins it.
The fix is in the fixture because the daemon is right to refuse work under pressure.

Not verified: the failure did not reproduce on marmot, so this is the likely cause only.
