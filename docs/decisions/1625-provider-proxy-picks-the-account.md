# 1625: the provider proxy picks the account, per task, among same-adapter accounts

Status: accepted (task 1641).

Decision: admission asks a pure function (`proxy::select`) which account a queued task uses, by the
owner's `priority` and each account's state. The answer is recorded per task in a file under the
data dir and becomes `Ctx.project.account`, which every existing consumer (lease, hold gate,
adapter, usage, holds) already reads. `account` in a project file is now a pin, `accounts` an
allow list, neither means every account of the project's adapter.

Why per task, not per step: the unclaimed-session accounting (`llm_free`) reserves a session for a
claimed task before its step asks; a per-step choice would need the reservation to float between
accounts. The task text also says a session does not move; moving is a later task.

Why same adapter only: `project.agent().provider` decides prompts, effort levels and tier maps in
dozens of places; an account of another adapter is skipped with that reason.

Why a file, not a store row or task override: the store is append-only with a migration lock, and a
task override key is read as a step setting.

Trust: `crates/daemon/src/sched.rs` is not edited. The new exit script `scripts/exit/s1635.sh` is under
`scripts/exit/**` (protected, but the task asks for it); nothing else touched is in `PROTECTED` (checked
by reading the list, not by running the protection scan).
