# 3144: the landing queue records its waits

**Decision.** Queued tasks get a wait with class `landing` and a reason text, restated when the
reason changes and ended when the task joins a batch.

**Why.** Landing is the largest share of lead time and was invisible to wait totals.

**Alternative left out.** Emitting from the planner: it would put event writes into a read-only
planning path. The recorder runs after the pass and only reads the queue.
