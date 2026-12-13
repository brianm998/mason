# 2188: a conflict resolution is held to the conflicted files

Decision: after a resolver runs, only the conflicted files are staged, anything else that differs
from git's own merge, any untracked file, or a history other than one merge commit of the two sides
is refused and the merge is undone. The resolution is inspected with the protected-path and weakening
scan; a finding holds the task for the owner instead of landing. The `resolver` command no longer
inherits the daemon's environment.

Why: `git add -A` let an unreviewed edit ride into the merge commit, and the daemon's tokens were
visible to the command.

Unverified: behaviour of resolvers that rely on other environment variables (they now need them
added to the allowlist); the known-file resolvers' new check was not exercised by a failing case.
