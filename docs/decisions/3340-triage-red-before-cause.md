# 3340: triage a red before finding the cause

Measured over 7 days, 105 of 206 red-test rows passed on rerun and 47 were red at the base; only
13 of 48 red batches had a real red, yet each held the queue in "finding the cause".

Decision: after a red verify run, rerun the failing tests alone once and read the known-red
ledger. Flaky (passes alone) and red-at-base (in the ledger) tests do not make the batch red; a
flaky one is recorded and gets one shared fix task. Only a reproduced red not in the ledger enters
`FindingCause`. The batch note shows the outcome.

Alternative not taken: a base run per test (costly; the ledger already records base reds).
Risk accepted: a test passing alone is not confirmed by a whole-binary rerun.
