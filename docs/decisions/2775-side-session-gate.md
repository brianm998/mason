# 2775: side sessions share one gate

Decision: every side session (conflict, fix, challenger, refine, critic, validation) goes through
`holds::side_session`. It never probes, so a held account is not retried by a side session;
validation waits because it is on the task's critical path; refine and the challenger defer
without a failure. Limit ends hold the account and tokens count against the task budget.

Why: these sessions started on held accounts, never held one on a limit, and some recorded no
tokens, the same blind spot as the #2154 drain. See docs/stages/s3022.md for what was not verified.
