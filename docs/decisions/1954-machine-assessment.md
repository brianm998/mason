# 1954: the machine assessment is the agent's judgment over daemon-gathered facts

Status: accepted (task 2114).

## Decision

MASON gathers facts (`inventory.rs`: what runs, its version line, simulator runtimes, SDK packages, Rust targets, GPU, memory, disk) on the coordinator and on every paired node (`GET /node/inventory`, answered as the node's user), and the New Project agent judges them against what the owner described. The daemon does not encode which tools a stack needs.

## Why

A rule table ("iOS needs Xcode") would be out of date at the next framework and could not cover "choose for me". The facts are cheap, objective and testable; the judgment is language, which is what the session is for. The daemon still checks what it can: every machine the verdict names must have been inventoried, the placement must be one of the four modes, and the agent cannot write the stored inventory or verdict (keys starting with `_` are MASON's).

## Consequences

- `blocking` is the agent's claim; Create refuses on it (409) until the brief's platforms or stack change, or the assessment is run again. An owner who disagrees changes the brief; the verdict is advice about machines, not a security boundary.
- A node that is too old, silent or refuses is listed with the reason rather than dropped.
- The contract (`contract.rs`, protected) changed: the `record_assessment` placeholder shape was replaced and `assess_machines` added.
