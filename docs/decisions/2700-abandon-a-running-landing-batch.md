# 2700: the owner can abandon a running landing batch

Status: needs the owner's approval (`crates/core/src/access.rs` and the landing code are protected).

**Decision.**

1. *Abandon is a yield with a reason.* The batch's runs stop through the same hook a forced member
   uses, and the batch ends through the yield path that queues its members again as they were. No
   strike, failure count, debt or send-back; the row ends as `abandoned`.
2. *Owner only, with a reason.* `POST /batches/{id}/abandon` is OwnerOnly and refuses a missing
   reason. A batch that is promoting is refused with 409, as it may already be pushing.
3. *A restart cannot undo it.* The resume record is marked `skipped:abandoned by the owner`.
4. *Recorded.* The existing override record lists it with who and why.

Why: after a false red was fixed on develop, the only ways to rebuild a batch on the new base were
a hand edit of the store and a daemon restart, which re-queues every in-flight test step.
