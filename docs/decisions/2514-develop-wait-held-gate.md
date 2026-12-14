# 2514: wait on the held account gate, not any wait

Decision: the idle-trim test waits for the develop step's account-gate reason ("waiting for claude") and asserts the sweep keeps the task (action null, state developing) before planting build output. Test-only; see s2739.
