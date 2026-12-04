# 1608: decision-card options carry owner steps, revised in a chat

Status: accepted (owner approval needed: `crates/adapter-api/src/contract.rs` is protected, "guards: the step contract's validation").

## Context

An option that needs the owner to run something on the coordinator or a node is one line of at most 160 characters, so the instructions do not fit, and the monitor sends the answer the moment it is clicked. The agent's instructions are also sometimes slightly wrong.

## Decision

Options carry `owner_steps` as data. The contract now accepts, on `ask` and `submit_diagnosis` options and on `submit_health`'s `needs_owner`, an array of at most 8 `{host, dir?, run, why, expect?}`: `host` is `coordinator`, `any` or a registered node's name (the daemon supplies the names; an unknown host is refused with its name, or for `ask` made a card problem as every card problem is), `run` is non-empty and at most 2000 characters, `why` is required and at most 300, `expect` at most 300, `host`/`dir` at most 200, no whitespace in a host. It refuses more than 8 steps, a non-object step, an empty `run` or `why`, over-long fields. A card without steps is unchanged. A new tool, `revise_steps {option, steps, why}`, validated the same way, exists only in the new `Steps` session kind, which is read-only and has no terminal tool.

Revisions are stored per version beside the card, keyed by its hash; the card's own text and hash do not change, so a revision never invalidates the waiting answer. The answer may carry `steps_run` (version, per step done / skipped / changed, with a note) and the note for the waiting agent lists them and names the steps session.

## Consequences

MASON never runs a command from `owner_steps`; the chat agent has Read/Grep/Glob and the one tool. No limit or gate was loosened: the new validation only adds refusals. Clients can show the steps once they read `steps` / `steps_version`.
