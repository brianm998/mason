# 2202: protect the scripts that run the gates, and keep the migration lock append-only

Decision: widen `PROTECTED` to the gate scripts, release and signing scripts, store migrations, build inputs and agent settings, and add an `append_only` landing key that makes `crates/store/migrations.lock` grow only against the base. A suite command runs from the task's own worktree, so an unprotected gate script let a task judge itself green; the lock was compared only with the same tree, so one change could rewrite a step and its hash together.

Unverified: under the default `holds = "review"` the widened list records and does not stop; it stops only with `holds = "owner"`. The default-deny protection of the gate-bearing crates is not decided and not done here.
