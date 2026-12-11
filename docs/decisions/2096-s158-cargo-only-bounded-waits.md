# 2096: s158 cargo-only and bounded push_auth waits

Decision: make s158 cargo-only so the cargo suite answers it, drop the workspace build and the rerun
helper, and give the two push_auth waits an exact 120 s bound (no 900 s floor) so a stuck wait fails
quickly with its message.

Why: the 900 s floor in `wait_poll` turned 90 s waits into 900 s and the runner killed s158 first.

Not changed: the floor for other tests (follow-up).
