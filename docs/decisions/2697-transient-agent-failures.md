# 2697: transient agent-session failures end as outside causes

Decision: failures that say nothing about the code (killed CLI, lost stream, connection errors,
context overflow, transient spawn errors) end as `NoResult`, `HostLost`, a provider hold, a fresh
session, or a timed hold. An unknown stays `AgentError`. Reason: an error must never stop the pipeline.
Not verified: behaviour on a live daemon.
