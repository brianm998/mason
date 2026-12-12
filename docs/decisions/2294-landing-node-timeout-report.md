# 2294: landing_node timeouts report the batch

Decision: make the failure name the wait before changing node code, because the two tests pass
on GitHub and fail only on a node, and a guessed fix would be unverifiable. Waits and
assertions are unchanged. Alternative rejected: raising the timeout (it was already 900 s).
Not verified: the node-side cause.
