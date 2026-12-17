# 2804: a repeated semantic finding on an unchanged task fails

The landing semantic check sends a task back with its finding. If the same finding set comes
again for the same submitted head, nothing can have changed, so the task fails with the findings
and the submission text, and the owner decides (retry from land, force, or wait). A changed finding
set or head still goes back. `CONFLICT_ROUNDS` and text conflicts are unchanged. The record is
`semantic-sent.json` in the task directory. Changes verdict logic in a protected file: needs owner approval.
Not verified: the exact head the daemon reads for a task whose head is unknown (then it always goes back).
