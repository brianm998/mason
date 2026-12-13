# 2312: recreate the integration worktree on a stale lock

Decision: a lock file in the integration worktree's git directory is stale (the batch owns the slot), so the worktree is deleted and recreated rather than the lock removed alone, because a git killed mid-write may have left a half-written index. Resolver timeouts only remove the lock, as the merge state is aborted next. Remote names are validated like branch names.
Rejected: deleting just the lock on assemble (trusts a half-written index). Cost: a cold build after a recreate.
Not verified: the stall itself was not reproduced; the tests create the lock by hand.
