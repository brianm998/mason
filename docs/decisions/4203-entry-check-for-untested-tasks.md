# 4203. Check forced skips before batch formation

A forced skip can leave a task with no evidence that its tests pass on the base.
Finding that out in a batch makes unrelated tasks wait for diagnosis.

Gate the submitted head when the owner left open debt for the test step, all
tests, or a suite of that step. Exclude landing-only pauses, moved-base debt,
automated debt and lists of remaining tests. Land now and owner overrides
retain their existing authority and leave an intervention.

One worker per project checks the merge with the current base in a detached
checkout, at landing rank, outside the batch slots. A green admits that head
even if the base later moves. Requiring another entry run on every base move
could starve a busy queue. Batch verification still applies, and the existing
tree and coverage rules decide which recorded passes count.

A conflict or new failure returns only the affected task. An inconclusive
checkout, network failure or timeout leaves it queued for retry with backoff.
Entry does not settle skip debt or replace post-landing checks.
