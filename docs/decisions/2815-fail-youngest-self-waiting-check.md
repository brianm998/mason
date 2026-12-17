# 2815: Fail the youngest self-waiting check on a slot deadlock

Decision (owner, 2026-12-15): when every unit of a resource is held by callers that each wait for one more for their own check, fail the youngest waiting check with "deadlock: retry" instead of only alerting. It is a bounded, retryable error, not a red round. At most once per resource per minute, after the deadlock has held for 5 s. Scheduler limits are unchanged. See stage s3062.
