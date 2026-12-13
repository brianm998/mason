# 2329: a paused provider is not a stuck task

A task parked on a provider the owner paused waits on a decision, like a step held for approval. Health reports it as a Note (no session starts) and not as a silent host or a stuck task; the owner lifts the pause. Restart and release stay refused. Stage s2554.
