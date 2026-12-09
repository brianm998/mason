# 1925: release the opencode hold after the session's wait is recorded

Decision: the test waits for the recorded provider wait before releasing the account,
instead of releasing at the first sight of the hold.

Residual: a stale 429 session can re-place a hold the owner just released. That is a
narrow product edge and is not changed here (no daemon change).
