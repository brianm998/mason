# 2995: bound the search of a red landing batch

Decision: the search spends at most six runs, skips the base probe when the ledger already
records the red on the base, and probes up to eight members side by side. Reason: a batch
of 3-4 took 5-8 runs plus a verify per fix. Not verified: real-batch run counts.
