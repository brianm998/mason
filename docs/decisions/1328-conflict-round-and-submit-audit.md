# 1328: conflict rounds are short; the dropped-lines audit runs at submit

Merge conflicts were 47% of send-backs, and dropped lines were found only at landing, a round
later. Decision: a conflict-only round gets a resolve-and-submit prompt, and `submit_change`
refuses a merge that dropped a landed line, naming file and line. Landing's audit stays as the
backstop. The change touches crates/landing/** (a constant and a shared function's home stay;
the audit logic is unchanged); the owner approved it on 2026-11-27.
