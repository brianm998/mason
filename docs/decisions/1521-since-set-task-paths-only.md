# 1521: the since-last-green set holds the task's own paths

Decision: narrow a task's later test step on paths its own patch touched, not on everything that differs from the last green tree. Base-only paths are left to the landing batch, which tests the merged tree.

Why: after a conflict merge, develop's commits made the whole workspace look changed (~3000 tests rerun). Trust: `suites.rs` is protected (what a test step proves); the owner approves. A path touched by both the task and develop stays in the set. The last green's merge base is stored (additive column); without it nothing is dropped.
