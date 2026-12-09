# 1995: Each account lists the tasks it is serving; task rows carry their account

Status: accepted (task 2179).

## Context

The monitors never said which LLM account served which task. A card's "Doing:" line
(`ProviderStatus.doing`) only describes holds and pacing, so it read "nothing" while work ran.

## Decision

- `ProviderStatus.serving` (39): repeated `ProviderTask { task, project, title, step, model,
  since_ms, waiting }`, read from the broker's `llm:<account>` leases (`Broker::llm_sessions`):
  running sessions first, then tasks admitted and waiting at the gate (`waiting`), oldest first.
  Built in `Ctx::usage`, so `GET /providers`, the `usage` view and `mason provider list` read one
  source. The list is by the lease's resource, the same count as `sessions_used`.
- `TaskRow.account` (35): `Daemon::account_of_task`: the proxy's choice, else the project's pin
  (which is the adapter's name when unpinned).
- `doing` keeps its meaning; only its proto comment is corrected. `account_label` was left out:
  clients show the account name.
- New fields only, appended.

## Not verified

Nothing was built or run by hand here beyond the checks. The Swift file `mason.pb.swift` was
regenerated with `protoc`/`protoc-gen-swift` when available (see the stage note). The exit test
depends on `fake-claude` honouring `sleep_ms` in a turn.
