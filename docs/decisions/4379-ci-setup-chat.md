# 4379: CI setup is an owner chat that files one task, with the freeze off

Context: a project with no CI connected usually has a workflow already, so the job is connecting
it (task #4596, owner approval of the plan on 2026-12-28).

Decisions:

- It is a second kind of setup chat beside release setup (decision 1878), not a mode of it. It
  changes nothing itself: it files one code task, which touches protected files and waits for the
  owner.
- The task writes `freeze_on_gate = false` unless the owner chooses the freeze. The definition's
  default is `true` once a gate is named, and a project whose CI is red today would freeze at once.
- It does not propose a landing mode and never asks for a token or a secret value.
- Its filings pass selfguard as release setup's do (open-task limit and rollback cooldown, not the
  week's or the period's agent counts), because the owner is in the chat asking for them.

These are instructions to the agent, apart from the filing rule; nothing in the daemon refuses a
task body that breaks them. The owner's approval of the task is the check.
