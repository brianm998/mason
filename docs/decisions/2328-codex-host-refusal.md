# 2328: a Codex host refusal outranks the agent's own end

Status: accepted (task 2550).

## Context

In djukebox #2537 every `exec_command` was refused because the writable root had a symlink in its path. The CLI reported it only on stderr; the agent asked, then requested exploration, and the task looped three times at about 400k tokens a round.

## Decision

A refusal the host causes is an environment failure. It is detected on stderr (in full) and in command output, becomes `Outcome::HostRefusal`, and is checked before the result, so it wins over `ask` and `request_exploration`. The task fails with `FailCause::HostRefusal` and the reason "environment problem, not the task's fault: ... Fix the host: the worktree path must have no symlink component". The cause is class Code: a retry cannot help until the owner fixes the host.

## Consequences

Only the symlink phrase is known; other unanswerable sandbox refusals are added to `host_refusal_in` as they are seen. Not verified: the CLI's other refusal strings.
