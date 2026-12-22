# 3352 — Spend fallback retries in the code-failure fixture

The fallback ladder can retry from develop twice after diagnosis ends without
a verdict. Both retries emit the same automatic retry event counted by the
test of the outside-failure policy. Waiting for a quiet interval leaves those
events in the log.

Use `file_task_ladder_spent` to seed the fallback history while leaving the
outside-failure retry budget available. Wait for the recorded handoff and
for diagnosis to finish so the pass sees a task free of diagnosis holds.
Keep counting every automatic retry event. Production recovery and retry
policy stay unchanged.
