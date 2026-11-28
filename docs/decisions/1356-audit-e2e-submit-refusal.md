# 1356: the submit refusal is the expected path in audit_e2e

Status: accepted (follows decision 1328).

## Context
Since s1338 `submit_change` refuses a merge that dropped a landed line, naming the file and line. The e2e test still expected landing to send it back.

## Decision
The e2e test asserts the refusal path: the agent sees the line in its prompt, restores it, and lands with no landing send-back.

## Consequences
- Landing's audit is the backstop and is covered by its own unit tests, not this e2e.
