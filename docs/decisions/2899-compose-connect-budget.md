# 2899: Compose monitor-tool connection budget

Decision: raise the connection wait from 15 s to 60 s and print the four readiness flags on timeout.
Cause of the slow connect is unproven; a loaded runner is the suspect. If it stays red, the flags
name the missing view.
