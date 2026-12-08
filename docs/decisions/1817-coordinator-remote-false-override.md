# 1817: coordinator_only overrides `remote = false`, and says so

Decision (owner, 2026-12-07): strict. Under `[nodes] coordinator_only` a `remote = false` suite
goes to a node, never to this Mac, with no per-suite exception and no exemption.

Why: this Mac runs none of the pipeline's work in that mode. The silent part was the cost: projects
filed "the test step ignores `remote = false`" as their bug. The run's `why` and the task view's
placement line now name the override and the node.

A device or `exclusive` suite has no node that fits and waits with that reason. A suite needing a
signing identity cannot be told apart, since there is no definition key for it and none is added;
projects fix their own suites to run on a node.
