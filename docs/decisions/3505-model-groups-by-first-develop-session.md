# 3505: model groups count a task for its first develop session

**Context.** One account runs several models, and `escalate_model` raises the last round.

**Decision.** `mason provider stats --by model` counts a whole task (outcomes, time, tokens, cost)
for the (project, account, model, effort) of its first develop session. The model is what ran: the
reported name, else the asked one, else `unknown`; a Codex run never carries a Claude name.

**Rejected.** Splitting a task between its sessions' models (the stronger model would get the credit
for work the earlier one did); using the figures in routing (the groups are not a controlled
comparison).
