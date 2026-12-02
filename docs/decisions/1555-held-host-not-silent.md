# 1555: a host held for the owner's approval is not silent

Decision: health reads the step's hold row (pending, `approved_by` unset; the test the Needs-you section uses) and `judge` does not report `stuck:host` for such a task. The lease-wait exclusion stays.

Why: the host is alive and waits for a decision, not a resource, so silence is expected. This changes a verdict, so the owner approves it (docs/self-hosting.md).
