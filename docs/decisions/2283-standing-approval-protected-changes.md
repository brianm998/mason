# 2283: a standing approval for protected-file changes

Decision: a per-project, owner-only, optionally expiring approval (table `standing_approvals`)
that `selfguard::gate_with` honours for protected-only changes, beside the per-task approval.

Why: the per-task approval needs one command per task, so a long run of self-tasks asks each time;
turning `holds` off loses the record and has no end. The grant keeps the hold record ("<owner>
(standing approval)") and the intervention log, and stops by itself.

Limits: it never covers a weakening finding or an unreadable change; hours are 1 to 168 and
"until turned off" is explicit (`null`). Expiry is judged from the stored end time at each check
(an expired grant is none), so no timer has to run; a sweep only records the end.

Trust: this edits `selfguard.rs`, `migrations.rs` and `migrations.lock`, so it waits for the owner.
Rejected: a config switch (needs a reload and has no end time); a per-task flag set at filing
(cannot cover tasks not yet filed).
