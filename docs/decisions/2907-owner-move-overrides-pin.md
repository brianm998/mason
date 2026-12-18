# 2907: an owner's Move overrides the project's pin and agent list

Decision: the owner's Move (`POST /tasks/{id}/move`, `mason task move <id> [--to X]`, the Move
button's offer) sets aside the project's `account` pin, its `accounts` list and its `agents`
list, so any configured account that accepts may take the session. The automatic move
(`[llm] move_after`) does not: an unattended move never leaves what the owner set.
Why: two projects pinned to Codex sat 30 hours behind its weekly limit while Claude was free.
Only the restarted session runs on the other account; the next step run goes back to the
project's own routing. The new session's hand-off note names the pin or list the move left, and
the old provider's model names are dropped by the rule of task 2961.
