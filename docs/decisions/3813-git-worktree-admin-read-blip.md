# 3813: a failed read of a worktree's admin files is an environment wait

**Decision.** A git error saying `failed to read` of `worktrees/<name>/commondir` or `gitdir`
is environmental: the step waits and retries as for a held lock, up to 15 minutes, and nothing
is charged to the task. The message's errno text is not matched (macOS says `Undefined error: 0`
for an empty file, Linux says `Success`). Other read failures and git errors still fail at once.

**Why.** The file belongs to another worktree that a concurrent `git worktree add` is still
writing. MASON's repo lock does not cover git run by agents or people.

**Trade-off.** An admin file left empty for good now fails the step after 15 minutes instead of
at once, with the same text in the reason.
