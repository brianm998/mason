# 3462: a release follows only the runs of the train's own trigger

**Context.** A repository may keep both `push` (tags) and `workflow_dispatch` on a release
workflow. A train then has two runs on one tag and sha, and only one of them is the build.

**Decision.** With `dispatch = true` only `workflow_dispatch` runs are followed; with `false` only
`push` runs. This holds for `poll`, `outcome`, `artifacts`, `locate`, `resume` and `rerun_failed`.
A dispatched run that is not listed yet is pending. Two uses keep both events, because they are
safer wide: `cancel` stops every unfinished run of the build, and a draft is not deleted as never
started while any run of the tag exists.

**Rejected.** Preferring the dispatched run but falling back to the push run (the push run can be
listed first, which is the same failure). Requiring repositories to drop one trigger (MASON cannot
enforce it).
