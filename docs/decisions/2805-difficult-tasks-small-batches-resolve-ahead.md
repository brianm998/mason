# 2805: Difficult tasks get small batches and their base conflict is resolved while they wait

Status: accepted (#3052)

A task predicted to conflict with the base or with two or more waiting tasks, with a semantic overlap, or touching a configured hotspot is difficult. A batch with a difficult task has at most `[plan] difficult_max` (3) tasks; a batch led by a clean task takes none. The resolver result for a predicted conflict with the base is a merge commit kept under `refs/mason/ahead/<task>/<head>`, merged by assembly in place of the head.

- The task's branch and pinned head are not moved: moving them would void the self-guard judgement and the tested-head pin (#2381). The cost is that a resolution at ahead time is not shown to the owner; this is a known gap.
- An unresolvable conflict goes back to development before any batch.
- Superseded by decision 3695 (#3910): without `agent_resolver` the pass runs with the known resolvers only.
