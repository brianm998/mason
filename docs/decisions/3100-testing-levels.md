# 3100: testing levels are task overrides

Status: accepted (task 3302). Amended by 4060: what `full` runs in the test step.

**Decision.** A task's requested testing is a `TestingLevel` (`none|smoke|medium|full`, default
`medium`) and an `override` flag, stored as task overrides `testing.level` and `testing.override`.
No new event kind, migration or `Task` field, which keeps `crates/core/src/task.rs` untouched.

**Trust.** `override` is the owner's, like `run_on`: refused with a reason from a tracker or an
agent (the level is accepted). Edits to `crates/definition/src/filing.rs` (parse, refuse, filer
help text) and `CLAUDE.md` (filer guidance) are needed because those are where filers are told how
to file.

**Widen only.** Without `override` the selector may widen from changed files, never narrow below
the filed level. The follow-up task enforces this; this one only records it.

**Change after filing.** `mason task testing` (owner) works until the task reaches its test step.
