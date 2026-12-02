# 1549: a landing's CI progress time does not count toward stuck:long

Decision: `stuck:long` for a landing subtracts the time its batch CI spent in polls where a job completed (passed + failed rose), as well as capacity waits. Context: #1470 was flagged at 139 min against a 120 min limit while its CI was passing jobs. A CI that completes nothing still counts in full, and the CI's own timeout and ci-stuck alert still bound it. Non-landing steps are judged as before.

Mechanism: `CiBook::update` (crates/daemon/src/batch_ci.rs) adds the interval since the previous poll to `progress_ms` when the completed count rose; `health::gather` passes it as `TaskFact.ci_progress_ms` only for a CI started at or after the landing state was entered.

Limitation: the book is in memory. A daemon restart drops it, so progress time restarts at 0, and a re-dispatched CI resets its count.

Approval: this loosens a health verdict, which decision 1457 says needs the owner's approval with the change. `scripts/exit/s1559.sh` is protected and needs it too.
