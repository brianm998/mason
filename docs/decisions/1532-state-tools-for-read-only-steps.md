# 1532: read-only steps read MASON's state through three tools

Decision: Explore, Diagnose, Health and Triage steps are offered `task_state`, `batch_state` and `node_state`. The daemon answers them from the store and registries, with no side effects, fenced as data. Develop, Review, Validate and Critique are not offered them. A health session reads state before asking the owner to confirm it.

Why: the sessions had no Bash and no `mason` CLI, asked the owner for live state, and timed out (23 of 30). The tools share the contract's socket and hook style with `fetch_ci` (decision 1450).
