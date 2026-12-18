# 2960: Admission gate on downstream backlog

Decision: a per-project `[flow]` gate in the registration file holds new work while the
downstream backlog is deep. It is off unless set, so no project changes behaviour until the
owner sets a limit. It lives in `flow.rs` so the protected `sched.rs` stays untouched. The
gate counts per project, as the existing check-queue hold does.
