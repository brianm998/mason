# 3338: reap a dead host's descendants from a recorded tree

Decision: the host writes its step's tree to disk while it runs, and the daemon reaps from that
record once the host is gone. Rejected: scanning for orphans by command name (touches other
steps) and relying on the host's stop path (never runs after SIGKILL). The start-time match
guards against pid reuse; the host-dead check guards a live host's tree.
