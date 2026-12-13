# 2302: node batch test admission is independent of the host

Decision: the batch-on-a-node test sets `max_other_cpu_pct = 100` and zero disk and swap limits and 8 job slots for its node, so its result does not depend on the machine it runs on. Other node tests keep the defaults. Alternative rejected: retrying the test, which hides the dependence.
Not verified: that the refusal was the cause on the GitHub run; the logs show only the marker text.
