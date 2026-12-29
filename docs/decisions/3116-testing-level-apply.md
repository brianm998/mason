# 3116: the test step and landing apply the testing level

Status: accepted (task 3303). Amended by 4060: a filed `full` narrows in the test step.

**Decision.** Effective level = filed level, widened (never narrowed) by what the changed files
want, unless `override`. Widening: C0 code → at least `medium`; paths no coverage pick can place or
that reach every target → `full`; docs and text only → the filed level. A task with no filed level
is not read at all, so default behaviour is untouched.

**Debt.** A task whose level is below `medium`, or whose `override` is below what the selector
wanted, owes the full test as a `tests:level` debt (once per task). It is a separate scope from
`tests:all` so it skips nothing; `debt_suites` treats both the same, so the debt machinery and
the nightly full test pay it.

**Landing.** The batch runs the widest effective level of its members; a member with no filed level
counts as `medium`. Members are widened by the batch's union change.

**Trust.** Edits to `scope.rs`, `suites/narrow.rs`, `landing.rs` and `affected.rs` (visibility only)
are the point of the task; see `docs/stages/s3363.md`.
