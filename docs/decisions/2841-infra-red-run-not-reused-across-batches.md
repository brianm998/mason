# 2841: an infra hold forgets the batch's red runs

Decision: when a batch is held because CI could not verify it, every red run kept for its base
and task heads is deleted. Greens stay. Reason: only the infra run itself was refused by
`keep_run`; the earlier red of the same batch under another filter was reused by the next
batch and failed the task (#2909). Decision 2595 still holds for the infra run.
