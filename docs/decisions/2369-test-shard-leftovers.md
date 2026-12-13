# 2369: A leftover child of a test must not hold the shard

Status: accepted.

A shard waited for its output pipe to close, which a leftover `sleep` held for up to 15 min. The
executable now runs in its own session; after it exits, output is drained for 2 s, the group is
killed with SIGKILL and the survivors named in the shard's output. The node sweep reuses the
leftover counter. What it kills: processes of the node's user with ppid 1, older than the job
that is ending, in no live host's group (host and command pids and their groups are
protected), never the node, its group, masond or a step host. Placement is untouched.
