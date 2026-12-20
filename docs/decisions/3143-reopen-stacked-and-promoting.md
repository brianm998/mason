# 3143: reopen stacked and promoting batches after a restart

Status: accepted (owner approved in the 2026-12-19 landing review).

A restart threw away verified work for stacked and promoting batches. Decision: stacked batches
record their parent and are assembled again in the same batch; promoting batches finish promotion
only if the head is still a fast-forward of the base and not on it, else they verify again.
Rejected: resuming a stacked tree as it stands (it holds a parent's unverified commits).
