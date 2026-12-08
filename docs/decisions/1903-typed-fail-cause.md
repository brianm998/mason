# 1903: failure class comes from a typed cause

A failure records a `FailCause` where it is raised and `FailClass` is derived from it, so rewording a reason cannot switch off automatic retry. Events without a cause (old logs, raise sites that name none) are classified from the reason text as before. Automatic retry gets a third try (2 min, 10 min, 60 min) inside the 24 h window; this budget change needs the owner's approval. A step that ran out of time is outside when over half of its run was queue waiting. Not every raise site is typed yet; the rest use the fallback.
