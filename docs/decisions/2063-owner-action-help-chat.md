# 2063: the owner-action help chat is its own session kind with one revising tool

## Cause

An owner stuck on an owner-action task had to find another chat and explain the task again. The
steps chat (decision cards) is tied to a card's option, not to a task's checklist.

## Decision

A new owner session kind, `owner-action`, one open per task, with its own step kind
(`OwnerActionHelp`) whose only tool is `revise_item`. Reasons:

- A separate step kind keeps the tool surface exact: the agent can correct instructions but has no
  tool that ticks, files or runs anything. Ticking stays the owner's, because a tick closes the
  task and the gate trusts it.
- Revisions are an event (`OwnerActionItemRevised`), not a side table, because the checklist
  itself lives in the world (decision 1713). Each field is optional so a revision of `how` keeps
  the item's `encode` and `verify`. A field can be replaced, not removed (`how` never empty).
- The chat reads a detached checkout of the base rather than the project's own directory, the
  same as the release setup chat, so an agent started in the adapter's normal mode (MASON's tools
  need it) is not inside the owner's working copy.
- `--print-prompt` (`print_prompt` in the request) gives the exit test and the owner a dry look at
  what the agent will be told, without opening a session or starting an agent.
- The prompt is built from names and instructions only, and a unit test checks it carries no
  `value` key. Nothing in MASON ever holds a secret's value, so there is nothing to leak from it;
  the rule to the agent is about what the owner might paste.

No gate, guard, budget or trust file is changed; the new exit script is under the protected
exit-test path.

## Verification

`cargo test -p mason-daemon --lib owneraction_help`, `cargo test -p mason-daemon --test it
owner_action_help`, `cargo test -p mason-engine --test owner_action`, `cargo test -p
mason-adapter-api the_owner_action_help`, `bash scripts/exit/s2288.sh`.
