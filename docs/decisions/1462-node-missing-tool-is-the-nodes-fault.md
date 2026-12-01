# 1462: a suite red only on a node for a missing tool is the node's fault

Status: proposed (the wording of a protected file waits for the owner).

## Context
The owner made the same correction on three tasks in two projects in one day: a suite went red on a node for a missing tool or SDK and the agent spent rounds on it.

## Decision
The built-in develop prompt says that this is the node's environment, not the change: no edits to code or suite commands for it, one MASON-project proposal naming the node and the tool, and one request to re-run the step on this Mac.

## Consequences
- It limits the cost only. Suites declaring `needs`, with placement skipping nodes without them, would remove the cause.
- Prompt packs that replace the built-in prompt do not carry the sentence.
