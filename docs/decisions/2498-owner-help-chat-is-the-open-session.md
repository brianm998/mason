<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2498: the owner's help chat is the option's open_session

Status: accepted.

An owner option with `open_session` and `owner_steps` gave two chats. Now there is one: the
Instructions dialog opens the `open_session` chat (kind `task`, write access, the task's worktree
or the fresh `claude/diag-<id>` one), seeded with the brief, facts and steps, and it keeps
`revise_steps` through a new `StepKind::OwnerHelp`. Done (with `steps_run`) is the one trigger:
it skips `open_session` if the chat is open, puts the steps note and the chat's `git diff --stat`
in the note of the task-moving action, and is refused while the chat is replying. An option with
steps and no `open_session` keeps the read-only steps chat.

`crates/adapter-api/src/contract.rs` is protected; the new kind needs the owner's approval. It is
read-write like `Chat`, and its prompt lets the agent edit files only when the owner asks.

Limit: the diffstat shows tracked files (and staged new ones), not untracked files.
